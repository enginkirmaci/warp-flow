---
verdict: ready
---

# Review

Task 03 — every harness step is told about the request's attachments. Branch
`agent/03-every-harness-step-is-told-about-the-requests`, reviewed in its
worktree against the task file, `spec.md` (acceptance criterion 7) and the
repository's `AGENTS.md`/ADRs.

## What I checked

**Spec.** `Run::prompt` (`crates/warp-flow-core/src/run.rs:2727`–`:2743`)
appends the sentence after the header's "The issue folder is …" line and before
the `if let Some(skill)` block, in the order the task prescribes. Its text is
the spec's:

> The request's attachments are in `<issue>/attachments`: `notes.txt`,
> `shot.png`. Read them as inputs for this step.

The names come from `crate::artifact::attachments(&self.issue)`, so the folder a
person drops a file into by hand is named too; `spec.md`'s `## Attachments`
section is never read for it. When the list is empty nothing is pushed, so an
issue folder without `attachments/` produces byte-for-byte the prompt it
produced before the feature. `artifact.rs`, the skill documents and the door are
untouched: `git diff main...HEAD -- .flow/workflow.toml crates/warp-flow-core/src/artifact.rs`
is empty. The version bumps in `Cargo.toml`, `Cargo.lock` and `version.toml` are
the pre-commit hook, not hand edits.

**Scope.** The task's "No file outside `run.rs` and `README.md` changes" line is
overridden by the answer to `questions/ask-code-task-03.md` (answer `1`: widen
this branch to repair `main`'s revision-3 readers). The widened files are the
two readers of `.flow/workflow.toml` (`tests/template_probe.rs`, `src/ui/graph.rs`)
and the docs that describe the close (`AGENTS.md`, `README.md`,
`docs/adr/0021`, `docs/plans/warp-flow.md`); the template itself is identical to
`main`.

**Correctness.** One `read_dir` per harness prompt — no per-step cached list, so
a file dropped while a run is in flight reaches the next step. The path is built
from `artifact::ATTACHMENTS_DIR`, never a literal, and the folder is the same
`self.issue` the header names. `filter_map(path.file_name())` cannot drop a
`read_dir` entry, and a non-UTF-8 name degrades through `to_string_lossy` the
way the rest of the file does. The reader itself already covers a missing
folder, a subdirectory and name order
(`crates/warp-flow-core/src/artifact.rs:1149`, `:1164`), so the prompt tests do
not need to re-assert them.

**Tests.** Both tests the task names exist at `run.rs:3676` and `:3725`, follow
`the_prompt_carries_the_step_skill_document` (`:3638`), and would fail in the
right direction: removing the sentence fails
`the_prompt_names_the_requests_attachments` on the folder path, each backticked
name and "Read them as inputs for this step"; adding it unconditionally fails
`a_prompt_without_attachments_names_none` on "The request's attachments". The
existing prompt tests are unchanged and pass.

**The widened repair** (`f411713`, `ee71a63`), checked because it rides on this
branch: the assertions that revision 3's picture moved out of the shipped
template were relocated, not dropped —
`a_join_gives_each_line_its_own_arrival` (`src/ui/graph.rs:2014`) measures a
three-line join on the `fork` fixture and the two-line one on `diagram()` (it
measured two before), `a_fork_under_a_loop_turns_below_it` (`:2436`) measures
the same geometry on `diagram()`, and
`a_channel_keeps_clear_of_the_boxes_it_passes` (`:2504`) keeps the `skip`/`roomy`
channel fixtures and adds the statement that no shipped dependency skips a
rank. `template_probe.rs` gained assertions on `approve-result`'s kind and its
dependency instead of only relaxing the list. I re-derived the graph doc
comment's "27 dependencies" for revision 3 (0+1+2+1+1+1+1+7+8+1+1+1+1+1) and it
matches.

## What I fixed

`README.md:5` still opened the pipeline as "write each task in its own worktree,
review it, run the repository's gates", the revision-2 order, while revision 3
runs the gates first and `f411713` had already corrected the plan's copy of the
same sentence. Swapped to "run the repository's gates, review it" (commit
`b67752e`, on the task branch). No other change.

## What remains

No findings. Final tree = `b67752e`, and on it:

- `cargo fmt --all --check` — clean
- `cargo fmt --all --manifest-path crates/warp-flow-core/Cargo.toml --check` — clean
- `cargo clippy --locked --all-targets -- -D warnings` — clean
- `cargo clippy --locked --all-targets -p warp-flow-core -- -D warnings` — clean
- `cargo test --locked -p warp-flow-core` — 236 lib + 45 probe tests pass,
  including both new prompt tests and both revision-3 template tests
- `cargo test --locked` — 109 lib + every app probe passes, including the
  `ui::graph` tests the repair moved
