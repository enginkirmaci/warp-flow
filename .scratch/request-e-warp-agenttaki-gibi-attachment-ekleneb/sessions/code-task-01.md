---
session: session-8017f34d-9135-47f0-991f-66e695246215
harness: dsh
step: code
task: 01
attempt: 2
status: done
updated: 2026-11-25T07:11:37Z
---
# Session: code

All gates are green and the tree is clean. Final state:

```
be6901d test(workflow): task 01 reads revision 3 in the graph and probe
c369d1d feat(new-run): the form attaches files and Create writes them
4a9333f flow: issue request-e-warp-agenttaki-gibi-attachment-ekleneb
```

## Report

**Finding from [`repairs/01.md`](/mnt/disk2/Developments/warp-flow/.scratch/request-e-warp-agenttaki-gibi-attachment-ekleneb/repairs/01.md) — answered.**

The `test` gate's exit 101 was not caused by task 01's diff. `main`'s template moved to revision 3 (`3763042`: gates above `review`, `approve-result` between `summary` and `cleanup`), but its two readers still measured revision 2: the five `shipped()` graph tests in [`src/ui/graph.rs`](src/ui/graph.rs) and two tests in [`crates/warp-flow-core/tests/template_probe.rs`](crates/warp-flow-core/tests/template_probe.rs). I reproduced the five graph failures on this branch before changing anything. The run has already answered this exact blocker with "widen the branch" — the previous run's `ask-code-task-01.md` and this run's `ask-code-task-03.md` — so `be6901d` carries the same revision-3 reader repair task 03 has as `f411713`. The template file itself is untouched. No task-01 test was weakened or removed.

**Commits**
- `c369d1d` — the feature: `NewRunForm` owns `attachments`; `pick_new_run_attachments` → `attach_new_run_paths` (reads on `cx.background_executor()`, names grown in order) → `adopt_new_run_attachments` (no-op once the form closed); the Attach chip, the wrapping strip with thumbnail/glyph chips and per-chip remove; `create_new_run` hands the list to `create_issue`; `read_attachment` refuses non-regular files; the four `#[allow(dead_code)]` markers and their comments are gone.
- `be6901d` — the gate repair described above, plus the revision-3 wording in `AGENTS.md`, `README.md`, ADR-0021 and the plan.

**Files changed** (feature + repair): [`src/ui/new_run.rs`](src/ui/new_run.rs), [`src/ui/window.rs`](src/ui/window.rs), [`tests/new_run_probe.rs`](tests/new_run_probe.rs), [`src/ui/graph.rs`](src/ui/graph.rs), [`crates/warp-flow-core/tests/template_probe.rs`](crates/warp-flow-core/tests/template_probe.rs), [`AGENTS.md`](AGENTS.md), [`README.md`](README.md), [`docs/adr/0021-a-run-cleans-up-after-itself.md`](docs/adr/0021-a-run-cleans-up-after-itself.md), [`docs/plans/warp-flow.md`](docs/plans/warp-flow.md), plus the hook's version files.

**Tests added**: `new_run_attaches_files_to_the_request` in [`tests/new_run_probe.rs`](tests/new_run_probe.rs) — real picker with a text file, PNG and folder, remove, re-attach, Create; asserts byte-for-byte copies and `spec.md`'s `## Attachments` in attach order. `a_non_regular_file_is_refused` in [`src/ui/new_run.rs`](src/ui/new_run.rs) binds a Unix socket and asserts the new refusal sentence.

**Checks run**: `cargo test --locked` (all suites green, including the 3 `new_run_probe` tests), `cargo test --locked -p warp-flow-core` (all suites green, 234 lib tests), `cargo fmt --all --check` on both manifests, and `cargo clippy --locked --all-targets -- -D warnings` on both crates.

**Reviewer first look**: `create_new_run`'s single borrow handing `&form.attachments` over, the background read plus the closed-form guards in `attach_new_run_paths`/`adopt_new_run_attachments`, and the socket refusal's placement before `fs::read`. The repair commit duplicates task 03's `f411713` content by design; identical changes should merge cleanly, and the conflict step is available if the queue disagrees.
