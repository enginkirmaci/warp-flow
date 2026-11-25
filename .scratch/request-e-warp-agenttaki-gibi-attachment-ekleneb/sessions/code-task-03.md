---
session: session-d3819f63-5116-40d2-b6e8-023975ac98f1
harness: dsh
step: code
task: 03
attempt: 2
status: done
updated: 2026-11-25T07:06:14Z
---
# Session: code

Verified the approved repair and finished the task. All gates are green on the final tree.

## Commits (branch `agent/03-every-harness-step-is-told-about-the-requests`)

- `0052566` — `feat(prompt): every harness step is told the request's attachments`
- `f411713` — `test(workflow): read revision 3 in the graph and probe` (the repair you approved; kept as-is)
- `ee71a63` — `chore(flow): keep the template byte-identical to main` (new, see below)

## What the task delivers

`Run::prompt` (`crates/warp-flow-core/src/run.rs`, after the "The issue folder is …" line) now reads `artifact::attachments(&self.issue)` and, when non-empty, appends:

> ``The request's attachments are in `<issue>/attachments`: `notes.txt`, `shot.png`. Read them as inputs for this step.``

Nothing is added when the folder is absent, so old issue folders read exactly as before. The list comes from the folder, not `spec.md`; `artifact.rs`, skills and the door are untouched. `README.md` gains the one sentence on what a session is told.

Tests added in `run.rs`'s `mod tests`: `the_prompt_names_the_requests_attachments` and `a_prompt_without_attachments_names_none`. The existing prompt tests are unchanged and pass.

## Acting on your answer

I kept the repair (`template_probe.rs`, `src/ui/graph.rs`, ADR-0021, the plan, `AGENTS.md`, `README.md`) rather than redoing it, and re-ran the gates on the final tree. One incidental byte in `f411713` needed undoing: it also added a final newline to `.flow/workflow.toml`, a file this step must never edit. `ee71a63` restores main's exact blob (verified identical hash), so the branch no longer touches the template at all. The repair's content is unchanged.

## Gates (final tree, v0.1.89)

- `cargo fmt --all --manifest-path crates/warp-flow-core/Cargo.toml --check` — clean
- `cargo fmt --all --check` — clean
- `cargo clippy --locked --all-targets -p warp-flow-core -- -D warnings` — clean
- `cargo clippy --locked --all-targets -- -D warnings` — clean
- `cargo test --locked -p warp-flow-core` — 236 lib + 45 probe tests pass, including both new prompt tests and both revision-3 template tests
- `cargo test --locked` — 109 lib + all app probes pass, including all `ui::graph` tests

No findings file was named for this round. Note the task's original "no file outside `run.rs` and `README.md`" line is overridden by your answer `1`; the version bumps to 0.1.89 are the repo's pre-commit hook.

## Reviewer: look here first

1. `crates/warp-flow-core/src/run.rs` — the prompt insertion and the two tests; check the sentence matches the task's shape exactly and the empty case adds nothing.
2. `src/ui/graph.rs` — three tests deliberately moved to other fixtures because revision 3's shipped picture no longer has those shapes (`a_join_gives_each_line_its_own_arrival` → `fork`/`diagram`, `a_fork_under_a_loop_turns_below_it` → `diagram`, `a_channel_keeps_clear_of_the_boxes_it_passes` now asserts every shipped link spans one rank). Confirm the coverage was relocated, not dropped.
3. `crates/warp-flow-core/tests/template_probe.rs` — the close now reads `summary → approve-result → cleanup`, with added assertions on the approval's kind and dependency.
