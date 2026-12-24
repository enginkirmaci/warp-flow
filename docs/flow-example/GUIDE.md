# Example: the 15-step implement flow

`workflow.toml` beside this file is a verbatim copy of warp-flow's own
`.flow/workflow.toml` at revision 6 — the flow shown in the Repos screen. It is
a working reference for the same pipeline in another repository: spec and plan,
a human plan gate, per-task implementation, deterministic gates, an AI review,
a version bump, a local merge with its repair steps, a summary, a human result
gate and cleanup.

To use it, copy `workflow.toml` to `<repo>/.flow/workflow.toml`, then adapt
it using the two lists below. Do not edit this copy.

## The shape

`depends_on` is read downwards: a step that names nothing waits for every step
above it. That is why `bump`, `merge`, `summary`, `approve-result` and
`cleanup` carry no list — the order above them is their dependency.

| # | Step | Kind | What it does | Waits for / loops |
| --- | --- | --- | --- | --- |
| 1 | `analyze` | harness (`analyze`, `spec.md`) | Reads the issue and writes the spec with risks, tasks and acceptance criteria | — |
| 2 | `approve-plan` | question | Human approves or rejects the plan | `answer_no` → `analyze` (max 2) |
| 3 | `code` | harness (`code`), `per_task` | Implements one task | — |
| 4 | `version` | gate, `per_task` | `python3 scripts/version.py check` | `code`; `gate_failed` → `code` (max 1) |
| 5 | `fmt` | gate, `per_task` | `cargo fmt --all --check …` | `version` |
| 6 | `clippy` | gate, `per_task` | `cargo clippy --locked --all-targets -- -D warnings …` | `fmt`; `gate_failed` → `code` (max 2) |
| 7 | `test` | gate, `per_task` | `cargo test --locked && cargo test --locked -p warp-flow-core` | `clippy`; `gate_failed` → `code` (max 2) |
| 8 | `review` | harness (`review`, `review.md`), `per_task` | Independent review of the green branch | `test`; `verdict_changes` → `code` (max 3) |
| 9 | `bump` | gate | `python3 scripts/bump.py` — moves the version and commits it on `main` | every step above |
| 10 | `merge` | merge, `per_task` | Local merge; on a conflict names `resolve-conflict`, on red gates names `fix-gates` | every step above |
| 11 | `resolve-conflict` | harness (`merge-conflict`), `per_task` | Resolves a merge conflict | `merge` |
| 12 | `fix-gates` | harness (`fix-gates`), `per_task` | Repairs a branch the merge gate rejected | `merge` |
| 13 | `summary` | summary (`summary.md`) | The engine writes the deterministic closing report from the issue folder | `merge` |
| 14 | `approve-result` | question | Human accepts or holds the result | `summary`; no edges |
| 15 | `cleanup` | cleanup | Removes merged worktrees and branches | `approve-result` |

## Keep these invariants

- The two human gates are `approve-plan` and `approve-result`, both `question`
  steps with no skill. Only `approve-plan` loops back on `answer_no`.
- `approve-result` must have **no** outgoing edge for `no`: the work is already
  on `main`, so a "no" is a block that holds the run and its cleanup for a
  person, never permission to proceed.
- `cleanup` waits for `approve-result`, not `merge`: the closing report is read
  while the branches it describes still exist.
- `merge` is a barrier. `on_conflict` and `on_gate_failed` must name steps that
  are enabled in the same file.
- Only `per_task` steps overlap; a workflow-level step (`analyze`,
  `approve-plan`, `bump`, `summary`, `approve-result`, `cleanup`) is
  `per_task = false`. A `summary` step carries no skill, harness, model,
  effort, command, edges or merge policy and writes one report after every task.
- A gate's exit code is all the engine reads; a gate may still act (the bump
  moves the version and commits it).
- A harness step's skill must be one warp-flow ships: `analyze`, `code`,
  `review`, `summary`, `merge-conflict` or `fix-gates`. The `summary` step
  itself is engine work (`kind = "summary"`), not a harness step; the
  `summary` skill remains for older harness-summary flows.
- `harness`, `model` and `effort` must be names warp-agent publishes in its
  catalog; leave one out to let the engine choose.
- `push = false` everywhere, with the merge in local mode.

## Change these for the target repository

| What | How |
| --- | --- |
| `name`, `revision`, `max_parallel` | A fresh file starts at `revision = 1`. `max_parallel` is how many `per_task` steps may overlap. |
| Gate commands | Replace every command with one that exists in the target repo and fails non-zero on its own. Order them cheapest-failing-first. |
| `version` gate | Keep it only if the repo has an equivalent version-consistency check; otherwise drop the step and give `fmt` `depends_on = ["code"]`. A missing `scripts/version.py` fails for the wrong reason. |
| `bump` gate | Keep it only if the repo has its own bump script. Otherwise drop the step; `merge` (no `depends_on`) still waits for everything above. |
| `timeout_secs` | Set each gate to what the repo's own CI allows. |
| `harness`, `model`, `effort` | Pick from the catalog of the machine that will run the flow. `commandcode/deepseek/deepseek-v4.1-flash` may not exist there. |
| `cwd` | `.` is the repository root. Change it only for commands that must run in a subfolder. |
| `produces` | Free file names inside the issue folder; keep `spec.md`, `review.md` and `summary.md` unless the skills say otherwise. A `summary` step writes its `produces` path (default `summary.md`). |

If the target repo has no version-bump convention at all, the flow still works:
drop `version` and `bump`, wire the remaining gates from `code`, and leave
`merge` with no `depends_on`.

## Validate and use

- Repos validates a flow before saving or adding and refuses a graph the engine
  would refuse; a repository with no flow opens on the shipped menu with every
  step off, so either copy this file in or build the same shape there. A
  repository with a legacy flow can hold more: each additional flow is
  `.flow/<id>.toml` with `name = <id>` (ADR-0028).
- `warp-flow-cli run <issue-dir> --dry-run` prints the prepared plan without
  running anything.
- A run pins the file when it starts; a save only reaches the next run.

## Creating one for another repo with an agent

Warp Flow's Repos view has an inline **New flow** composer: **Generate with Warp
Agent** runs this skill in an isolated draft checkout and shows the validated
draft for **Add flow**, with an optional existing workflow as the example. The
same example is also installed as the `warp-flow-example-flow` skill in
`~/.agents/skills/`, so a chat in Warp Agent or DeepSeek Harness opened on the
target repository can read it, inspect the repository's real build commands and
write the adapted file. A prompt that works:

> Use the warp-flow-example-flow skill. Inspect this repository's build, lint
> and test commands, then create `.flow/workflow.toml` by sampling the example.
> Tell me which steps you dropped or changed and why.
