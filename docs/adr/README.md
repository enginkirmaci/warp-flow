# ADRs

Architecture decisions for warp-flow. The numbers are inherited from
warp-suite: the family's contract decisions stay there (warp-flow's own door is
ADR-0012 there), so the series starts at 0008 and a new decision takes the next
free number in the family series — the two repositories share one numbering
sequence, and numbers are never reused. This repository's highest is 0035, so
its next decision takes 0036.

Write one when a choice is hard to reverse and someone later will ask why. One
record per decision. An accepted ADR is amended in place when the contract it
records changes: its status block gains an explicit amendment line naming the
date and what changed, and the body is brought to what the code now enforces.
A record that is superseded in one respect says so in its status line and links
the record that supersedes it; the superseded wording is kept as the history
of the choice. A proposed record is not a decision yet and says what is not
enforced.

## Records

| ADR | Title | Status |
| --- | --- | --- |
| [0008](0008-the-engine-never-calls-a-model.md) | The engine never calls a model | accepted |
| [0009](0009-the-issue-folder-is-the-protocol.md) | The issue folder is the protocol | accepted, amended |
| [0010](0010-workflows-are-declarative-and-revisable.md) | Workflows are declarative and revisable | accepted, amended |
| [0011](0011-warp-flow-reaches-harnesses-through-the-door.md) | warp-flow reaches harnesses through the warp-agent door | accepted, amended |
| [0013](0013-a-repository-keeps-its-flow-files-in-one-folder.md) | A repository keeps its flow files in one folder | accepted, amended; one half superseded by 0015, one by 0028 |
| [0014](0014-a-steps-place-is-its-dependencies.md) | A step's place is its dependencies | superseded in one respect by 0018, amended |
| [0015](0015-a-gate-is-a-step.md) | A gate is a step | accepted, amended; supersedes part of 0013 |
| [0016](0016-a-step-may-send-the-work-back.md) | A step may send the work back | accepted; superseded in one respect by 0023 |
| [0017](0017-a-step-names-the-harness-it-runs-on.md) | A step names the harness it runs on | accepted |
| [0018](0018-the-file-is-read-downwards.md) | The file is read downwards | accepted; supersedes part of 0014 |
| [0019](0019-the-bump-runs-as-a-gate.md) | The bump runs as a gate | accepted, amended |
| [0020](0020-a-merge-names-its-conflict-step.md) | A merge names its conflict step | accepted |
| [0021](0021-a-run-cleans-up-after-itself.md) | A run cleans up after itself | accepted, amended |
| [0022](0022-analyze-writes-the-plan.md) | Analyze writes the plan | accepted, amended |
| [0023](0023-a-graph-may-loop.md) | A graph may loop | accepted, amended |
| [0024](0024-a-merge-names-the-step-that-fixes-its-gates.md) | A merge names the step that fixes its gates | accepted |
| [0025](0025-a-session-may-stop-and-ask.md) | A session may stop and ask | accepted, amended |
| [0026](0026-the-session-write-boundary-belongs-to-the-harness.md) | The session write boundary is the harness's | proposed |
| [0027](0027-review-actions-and-held-results.md) | Review actions are engine operations | accepted |
| [0028](0028-multiple-flows-per-repository.md) | A repository may hold more than one flow | accepted |
| [0029](0029-warp-agent-flow-authoring.md) | Warp Agent authors a flow in an isolated draft workspace | accepted |
| [0030](0030-flow-agent-isolation.md) | A flow may own its harness agent through a policy in the repository | accepted |
| [0031](0031-verified-merges-and-trusted-answers.md) | A task resolves only through a verified merge, and an answer only from the recorded question | accepted |
| [0032](0032-recoverable-commit-points-and-bounded-timeouts.md) | Commit points are durable obligations; timeouts end the whole process tree | accepted |
| [0033](0033-skip-and-rerun-are-recorded-dispositions.md) | Skipping a task and rerunning from a step are recorded dispositions, never success | accepted |
| [0034](0034-question-steps-may-ask-select-multi-or-text.md) | A question step may ask select, multi or text, and only a person answers | accepted |
| [0035](0035-pr-merge-mode-is-opt-in-and-never-auto-merges.md) | PR merge mode is opt-in, opens a pull request, and never auto-merges | accepted |
| [0036](0036-per-step-mcp-off-uses-warp-agent-runtime-mcp.md) | A step disables MCP through Warp Agent's runtime MCP switch | accepted |
