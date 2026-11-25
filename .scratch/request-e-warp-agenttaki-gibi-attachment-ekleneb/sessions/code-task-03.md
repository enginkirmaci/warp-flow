---
session: session-1eaccd48-2e37-4517-91ee-b042e5689e32
harness: dsh
step: code
task: 03
attempt: 1
status: done
updated: 2026-11-25T05:42:22Z
---
# Session: code

I stopped at a decision only a person can make. Here is what I did and why.

## Committed

`0052566` on `agent/03-every-harness-step-is-told-about-the-requests`:

- `crates/warp-flow-core/src/run.rs` — `Run::prompt` now follows its "The issue folder is …" line with the request's attachments when the folder has them: the folder's files in name order, each in backticks, then "Read them as inputs for this step". The list is `artifact::attachments`, not `spec.md`'s section, so a file dropped into `attachments/` by hand reaches the next step too. An issue without the folder adds nothing, so a run created before this feature reads exactly as it did.
- `crates/warp-flow-core/src/run.rs` tests — `the_prompt_names_the_requests_attachments` (writes `notes.txt` and `shot.png`, asserts the folder path, both names and the sentence) and `a_prompt_without_attachments_names_none`. The existing prompt tests are unchanged and pass.
- `README.md` — one sentence in the paragraph on what a harness session is told.
- `version.toml` / `Cargo.toml` / `Cargo.lock` — the pre-commit hook's documented bump, 0.1.86 → 0.1.87.

Checks: `cargo test --locked -p warp-flow-core --lib` 236 passed; both new tests pass; `cargo fmt --all --check` and the core manifest clean; `cargo clippy --locked --all-targets -p warp-flow-core -- -D warnings` clean.

## Why I stopped

The task's `Done when` requires `cargo test --locked -p warp-flow-core` to pass, and it does not — on `main`'s tip `4a9333f`, before my diff. I stashed my change and reproduced it on the clean tree: `template_probe.rs` fails 2 of 10 and `src/ui/graph.rs` fails 5 of 109. The cause is `3763042`, which moved `.flow/workflow.toml` to revision 3 (adding `approve-result` between `summary` and `cleanup`, moving `review` below `test`) without updating the probe or the graph fixtures that `include_str!` the template.

Repairing that means editing `template_probe.rs`, `src/ui/graph.rs` and possibly ADR-0021 — all outside the task's "no file outside `run.rs` and `README.md`" line, and `.flow/workflow.toml` is off-limits to this step. The previous run hit the same class of blocker and its answer was "widen this branch", so I did not assume it applies again.

The question is at `questions/ask-code-task-03.md` with the three options. I wrote no result file, as the protocol asks.
