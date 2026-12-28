# Example: the 15-step implement flow

`workflow.toml` beside this file is the **language-neutral skeleton** of the
15-step pipeline shown in the Repos screen: spec and plan, a human plan gate,
per-task implementation, deterministic gates, an AI review, a version bump, a
local merge with its repair steps, a summary, a human result gate and cleanup.
Its gate commands are `REPLACE: ...` placeholders. Replace every one of them
with the target repository's own check before the flow runs; the recipes below
show where the commands come from for several ecosystems. Do not edit this
copy.

To use it, copy `workflow.toml` to `<repo>/.flow/workflow.toml`, then adapt it
using the lists and recipes below. `docs/flow-example/` is the canonical copy;
`.flow/workflow.toml` in warp-flow's own repository is warp-flow's Rust flow and
is not this skeleton.

## The shape

`depends_on` is read downwards: a step that names nothing waits for every step
above it. That is why `bump`, `merge`, `summary`, `approve-result` and
`cleanup` carry no list — the order above them is their dependency.

| # | Step | Kind | What it does | Waits for / loops |
| --- | --- | --- | --- | --- |
| 1 | `analyze` | harness (`analyze`, `spec.md`) | Reads the issue and writes the spec with risks, tasks and acceptance criteria | — |
| 2 | `approve-plan` | question | Human approves or rejects the plan | `answer_no` → `analyze` (max 2) |
| 3 | `code` | harness (`code`), `per_task` | Implements one task | — |
| 4 | `version` | gate, `per_task` | The repository's version consistency check (optional) | `code`; `gate_failed` → `code` (max 1) |
| 5 | `format` | gate, `per_task` | The repository's format check | `version`; `gate_failed` → `code` (max 1) |
| 6 | `lint` | gate, `per_task` | The repository's lint, analyzer or build check | `format`; `gate_failed` → `code` (max 2) |
| 7 | `test` | gate, `per_task` | The repository's test command | `lint`; `gate_failed` → `code` (max 2) |
| 8 | `review` | harness (`review`, `review.md`), `per_task` | Independent review of the green branch | `test`; `verdict_changes` → `code` (max 3) |
| 9 | `bump` | gate (optional) | The repository's version bump; it commits on `main` | every step above |
| 10 | `merge` | merge, `per_task` | Local merge; on a conflict names `resolve-conflict`, on red gates names `fix-gates` | every step above |
| 11 | `resolve-conflict` | harness (`merge-conflict`), `per_task` | Resolves a merge conflict | `merge` |
| 12 | `fix-gates` | harness (`fix-gates`), `per_task` | Repairs a branch the merge gate rejected | `merge` |
| 13 | `summary` | summary (`summary.md`) | The engine writes the deterministic closing report from the issue folder | `merge` |
| 14 | `approve-result` | question | Human accepts or holds the result | `summary`; no edges |
| 15 | `cleanup` | cleanup | Removes merged worktrees and branches | `approve-result` |

The ids are the skeleton's names. A repository may rename a gate (for example
`format` → `fmt`, `lint` → `build`); update every `depends_on`, edge and merge
reference that names it. The harness skill names are fixed and cannot be
renamed.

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
  itself is engine work (`kind = "summary"`), not a harness step; the `summary`
  skill remains for older harness-summary flows.
- `harness`, `model` and `effort` must be names warp-agent publishes in its
  catalog; leave one out to let the engine choose. The skeleton leaves all three
  unset so it is model-neutral; set them from the catalog of the machine that
  will run the flow.
- A harness step's `agent` is optional and must be a name the harness publishes
  in its live catalog; the flow editor offers only selectable agents. A flow
  that wants its own agent keeps a policy at `.flow/agents/<agent-id>.toml`
  instead: the editor's **Agent isolation** section creates it and assigns the
  harness steps, and its auto-proposal allows every skill installed on the
  machine at install time (`skills = ["*"]`). Do not hand-add `agent` fields
  that disagree with the policy — the policy's `steps` and the flow's
  agent-named steps must match exactly.
- `push = false` everywhere, with the merge in local mode.
- No gate command may be left as `REPLACE: ...`, and no gate may name a binary
  or script the repository does not have.

## Recipe: choose the gates for the repository

Read the repository's `AGENTS.md`, README, CI files and manifests; the
repository's own commands win. Keep a gate only after verifying the command
exists and fails non-zero on its own (run it on `main`). Order gates
cheapest-failing-first. When the repository has no version check or bump
script, drop those two steps and set the first kept gate's `depends_on` to
`["code"]`; `bump` has no `depends_on`, so dropping it keeps `merge` waiting for
everything above.

### Supported recipes at a glance

| Ecosystem | `format` | `lint` | `test` | `version` / `bump` |
| --- | --- | --- | --- | --- |
| Rust / Cargo | `cargo fmt --all --check` | `cargo clippy --locked --all-targets -- -D warnings` | `cargo test --locked` | repo script (e.g. a version check/bump script), else drop |
| .NET / C# | `dotnet format --verify-no-changes` | `dotnet build --warnaserror` (or the CI build/analyzer command) | `dotnet test` | repo script/tool; `Directory.Build.props`/`*.csproj` version checks only if the repo has one — else drop |
| Node / TypeScript | the repo's formatter check (e.g. `npm run format -- --check` or `pnpm format -- --check`) | `npm run lint` (repo script) | `npm test` (repo script) | repo script (e.g. `npm version` wrapper) or drop |
| Python | the repo's formatter check (e.g. `ruff format --check .`) | `ruff check .` / `mypy` (only if configured) | `pytest` (or the repo's runner) | repo script or drop |
| Go | `test -z "$(gofmt -l .)"` on Unix, or the repo's format script | `go vet ./...` | `go test ./...` | tags/release tooling: drop unless the repo has a script |

These are starting points, not truths: substitute whatever the repository
actually uses (uv, pnpm, yarn, poetry, MSBuild, Nuke, Make, just, CI scripts).
A command that is verified nowhere in the repository must not be a gate.

### .NET

- `format`: `dotnet format --verify-no-changes` (some solutions also need a
  restore first; use the repository's CI command). If the repo uses `csharpier`
  or another formatter, use its `--check` form.
- `lint`: `dotnet build --warnaserror` treats warnings as errors; if the repo
  already sets `TreatWarningsAsErrors` in `Directory.Build.props`, a plain
  `dotnet build` may be the CI check. Keep the analyzer/`-warnaserror` behavior
  the repository enforces in CI. `dotnet build -c Release` is one common form.
- `test`: `dotnet test` (or `dotnet test <solution-or-project>` from the repo
  root; add `--no-build` only if the preceding build gate produces the test
  binary, and verify it). The `code` skill's narrow target is a filter the
  test runner supports, e.g. `dotnet test --filter FullyQualifiedName~SomeTest`.
- `version` / `bump`: .NET versions often live in `Directory.Build.props` or
  `*.csproj`; use the repository's script or `dotnet tool` if it has one,
  otherwise drop both steps. Do not invent a script.
- Generated output: `.NET` writes `bin/` and `obj/`; the repository must ignore
  them in `.gitignore` (the merge refuses a dirty checkout outside
  `.scratch/`). A `packages.lock.json` is a generated lockfile when NuGet lock
  mode is on; the `merge-conflict` skill treats lockfiles and version-owned
  files as generated and resolves them from `main` followed by the repo's
  restore/check.
- Toolchain on `PATH`: gates run through `sh -c` (Unix) or `cmd /C` (Windows)
  with the flow process's environment, so a `dotnet` installed in a shell
  profile or a non-default directory may be missing. Prefix the repository's
  setup or the SDK's bin directory in the command:
  `export PATH="$HOME/.dotnet:$PATH"; dotnet test` on Unix,
  `set PATH=%USERPROFILE%\.dotnet;%PATH%` followed by `&&` on Windows (or a
  workflow-level env if your flow file carries one). Never assume a login shell.
- Platform syntax: `export`, `;` and `$(...)` are POSIX shell syntax and do not
  run under `cmd /C`; `%VAR%` is Windows-only. Keep commands portable (plain
  `dotnet ...` works in both shells) or write a separate flow for each platform.

## Environment and Windows commands

- A top-level `[env]` table sets environment variables for every gate command:

      [env]
      PATH = "/opt/toolchain/bin"
      DOTNET_CLI_TELEMETRY_OPTOUT = "1"

  Every key overrides the inherited environment except `PATH`, which is
  **prepended** to the inherited `PATH` (the standard commands a shell script
  calls stay reachable). The same table is applied to every gate on every
  platform.
- A gate step may carry `command_windows` beside `command`: on Windows the
  override runs, on Unix `command` runs. Omit it when one portable command
  (`dotnet test`, a repository wrapper script) works on both. Do not leave
  `REPLACE:` placeholders in either field.
- The flow's harness prompt names the enabled task-branch gate commands and the
  `[env]` values, so a code or review session can learn the repository's
  toolchain without searching the disk. The repository's own docs and CI are
  still the authority; keep them in sync with the gates.

### Rust / Cargo

- `format`: `cargo fmt --all --check`; `lint`: `cargo clippy --locked --all-targets -- -D warnings`;
  `test`: `cargo test --locked`. Add `--manifest-path <path>` when the workspace
  manifest is not at the root. The flow's shell may omit `~/.cargo/bin`; prefix
  the POSIX form `export PATH="$HOME/.cargo/bin:$PATH";` (Windows:
  `set PATH=%USERPROFILE%\.cargo\bin;%PATH%` and `&&`).

### Node / TypeScript and Python and Go

- Take the commands from `package.json` scripts / the chosen package manager's
  lockfile commands and from the repository's CI, not from a default guess. The
  same PATH and platform-shell notes apply (e.g. `nvm`/`mise` shims are not
  loaded by `sh -c`).
- Go has no conventional version-bump script; drop `version` and `bump` unless
  the repository owns one.

## Change these for the target repository

| What | How |
| --- | --- |
| `name`, `revision`, `max_parallel` | A fresh file starts at `revision = 1`. `max_parallel` is how many `per_task` steps may overlap. |
| `disable_mcp` | Optional on harness steps (`true` or omitted). Disconnects the workspace's runtime MCP servers in Warp Agent for that step's session and reconnects them afterwards; fails closed if the running Warp Agent host or harness cannot toggle MCP. |
| Gate commands | Replace every `REPLACE: ...` with a verified command from the repository. Drop a gate the repository has no equivalent for and rewire `depends_on`. |
| `version` gate | Keep it only if the repo has an equivalent version-consistency check; otherwise drop the step and give `format` `depends_on = ["code"]`. |
| `bump` gate | Keep it only if the repo has its own bump script/tool. Otherwise drop the step; `merge` (no `depends_on`) still waits for everything above. |
| `timeout_secs` | Set each gate to what the repo's own CI allows. |
| `harness`, `model`, `effort` | Pick from the catalog of the machine that will run the flow, or leave unset. `commandcode/deepseek/deepseek-v4.1-flash` may not exist there. |
| `agent` | Leave unset for the harness default, or pick a selectable agent from the catalog. A flow's own agent comes from the editor's **Agent isolation** section, not from a sample file. |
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
- A run pins the file when it starts; a save only reaches the next run, and a
  flow with an agent policy pins that policy beside the flow.
- A flow with harness steps gets its own agent policy on the first save of a
  fresh repository flow, or on **Add flow** in the New flow composer. The
  policy and flow share one revision and are written together; installing the
  agent on a machine needs one approval per flow, and a failed install leaves
  the flow saved with a notice.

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

(When a toolchain is not named, read the repository's manifests and CI and
choose the matching recipe; never leave a `REPLACE:` placeholder.)
