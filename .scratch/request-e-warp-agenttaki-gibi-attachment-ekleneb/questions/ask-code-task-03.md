---
kind: question
asked_by: code
state: consumed
answer: 1 — widen this branch. The repair is already committed on it as f411713 (template_probe.rs, src/ui/graph.rs, ADR-0021, the plan, AGENTS.md and README now read revision 3). Verify the gates and finish; do not redo the repair.
task: 03
---

# Question: should task 03's branch repair main's red suite, or wait for a separate fix?

Task 03's own change is done and committed (`0052566`): `Run::prompt` names the
request's attachments, `the_prompt_names_the_requests_attachments` and
`a_prompt_without_attachments_names_none` pass, and the core lib suite is green
(236 passed). But the task's `Done when` also requires
`cargo test --locked -p warp-flow-core` to pass, and it does not — on `main`'s
tip `4a9333f`, before this diff, not because of it.

I stashed my change and reproduced both failures on the clean tree:

- `crates/warp-flow-core/tests/template_probe.rs` (2 failed, 8 passed):
  - `the_repositorys_own_template_reads_downwards` expects
    `[… code, review, fmt, clippy, test, bump … summary, cleanup]`; the template
    now reads `[… code, fmt, clippy, test, review, bump … summary,
    approve-result, cleanup]`.
  - `the_repositorys_own_template_cleans_up_after_the_merge` expects
    `cleanup.depends_on == ["merge", "summary"]`; the template now has
    `["approve-result"]`.
- `src/ui/graph.rs` (5 failed, 104 passed): `shipped()` is
  `include_str!("../../.flow/workflow.toml")`, so the picture the tests measure
  moved with the template — `a_fork_shares_one_stem`,
  `a_loop_takes_the_nearest_lane_inside_the_picture`,
  `a_channel_keeps_clear_of_the_boxes_it_passes`,
  `a_fork_under_a_loop_turns_below_it`, `a_join_gives_each_line_its_own_arrival`.

The cause is `3763042` ("refactor: remove obsolete files and update workflow for
attachment handling"): it moved `.flow/workflow.toml` to revision 3 — adding the
`approve-result` question between `summary` and `cleanup`, and moving `review`
below `test` — without updating the probe or the graph fixtures that read it.

Task 03's `Done when` says "No file outside
`crates/warp-flow-core/src/run.rs` and `README.md` changes", and the code skill
forbids editing `.flow/workflow.toml`. So the gate cannot pass without a
decision I cannot make. The previous run hit the same class of blocker and its
question was answered "widen this branch rather than repair main separately"
(`.scratch/new-run-icin-…/questions/ask-code-task-01.md`, answer `1`), which is
why I am asking rather than assuming.

What should this step do?

1. **Widen task 03's branch**: update `template_probe.rs` and `src/ui/graph.rs`
   to revision 3 (and amend ADR-0021's cleanup rule if `approve-result` is meant
   to sit between the summary and the cleanup), so the gate passes and the fix
   lands with this task. This overrides the task's "no file outside" line.
2. **Leave the branch as it is**: a person repairs `main` separately (update the
   probe and the graph fixtures to revision 3, or restore revision 2's shape),
   then the gate is re-run. The run waits here until then.
3. **Something else** — say what.
