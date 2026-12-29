# warp-flow — agent instructions

The suite's conventions apply: read
[`../warp-suite/AGENTS.md`](../warp-suite/AGENTS.md) first. This file adds only
the app-specific facts.

## Shape

`crates/warp-flow-core/` is the engine — no UI, no model client, no network of
its own: it talks to Warp Agent's headless runtime through the protocol-4
door. `src/` is the desktop app, `src/bin/warp-flow-cli.rs` the headless
driver over the same `core::prepare`. Flow's own board door (`src/door.rs`) is
a separate protocol-1 server and is unchanged. A repository's flows are the
legacy `.flow/workflow.toml` plus named `.flow/<id>.toml` files; the engine's
`flows` module owns identity, resolution and creation (ADR-0028), and a run
pins its chosen graph to `.scratch/<slug>/workflow.toml` (ADR-0010). `--version`/`-V` is
answered before logging or a window, because the family's About list fills
itself by spawning every installed member with `--version` at a two-second
deadline.

## The Warp Agent client

- The client requires protocol 4 from `app: "warp-agent"`: it authenticates,
  pings, and rejects an old v3 or unknown owner with a named
  `Error::DoorUnavailable`; it never silently uses or kills an old GUI.
- Run dispatch — the app host driver and `warp-flow-cli`'s real `run` —
  resolves `warp-agent-cli` beside the registered `warp-agent` executable and
  ensures it through the shared `warpui-kit-platform` helper
  (`ensure_started`): detached `warp-agent-cli serve` with null stdio and no
  Windows console, bounded wait, fresh endpoint/token reads and auth-race
  retry. There is no `PATH`, arbitrary-neighbour or GUI fallback.
- Passive paths — the workflow catalog/model read, status/metadata lookups,
  watchers and `--dry-run` — never start a host. Do not put `ensure_started`
  in a render, catalog or watcher path.
- Flow drafting follows the same explicit/headless rule: only the New flow
  composer's **Generate with Warp Agent** calls `ensure_started`, through
  `src/author_host.rs`, for an external protocol-4 session in an isolated
  temporary draft checkout. The target working tree and its `.flow/` are not
  written until **Add flow**; catalog reads, the flow-scoped editor and example
  previews never start a host. The core authoring module never calls `ensure_started`.
  The isolation chat is the other explicit action: only **Edit with Agent**'s
  **Send** calls `ensure_started`, through `src/isolation_chat_host.rs`, for
  its own external session; opening the panel or rendering it starts nothing.
- Before a session exists, missing companion, spawn failure, an old v3/unknown
  owner, timeout or persistent auth failure stay `Error::DoorUnavailable` and
  the engine keeps `waiting_for: warp-agent` (no attempt, repair or session).
  A transport loss after `harness create` succeeded stays a failed attempt
  under Flow's existing retry policy.
- Flow owns its sessions: subscribe before `harness create`, learn the id from
  the push, and prompt with `harness send_prompt`. Sessions stay
  external/client-owned; the engine, workflow client, host driver, CLI and
  Flow's door never call `run-prompt`, `open-workspace`, `new-chat` or
  durable-run/adoption verbs, and never add auto-approval or auto-allow to its
  workflow gates. The runtime must not adopt, auto-continue or auto-answer
  Flow's sessions. The one exception to `run-prompt` is the app-level
  read-only **Explain this failure** action below; it is not a run path.
- External sessions in `author.rs` (`draft` and `run_external_session`, shared
  by drafting and isolation chat) resubscribe with the same subscription id on
  a `subscribe-overflow` push and reconcile through `harness session`/
  `sessions`/`transcript` instead of failing on the first lost stream (run
  steps in `door.rs` deliberately keep failing overflow fast into a repair).
  Their teardown stops a workspace-scoped `opencode` (v1) server with `harness
  stop` for the private temporary `directory` (never app-scoped `dsh` or
  `opencode-v2`), and temporary checkouts are removed through
  `author::remove_temporary_tree`, which retries transient lock/permission
  errors (`5`/`32`/`33`/`145` on Windows) with backoff: the v1 server is spawned
  with `current_dir(directory)` and otherwise keeps the folder locked on
  Windows (`os error 32`).
- **Explain this failure is the only read-only AI action.** `src/explain.rs`
  is pure: it builds the bounded context and prompt from the run record and
  the host snapshot, never reads `.scratch`, and never includes a session
  transcript. `src/ui/run_explain.rs` owns the UI and the shared
  `warpui_kit_platform::ai_action` call: protocol-4 `run-prompt`, workspace
  `general`, `background: true`, no tools, no GUI. Triggers are the blocked
  card and run-error band (the **Explain with Agent** button), and the run
  overflow menu (the **Explain this failure** row); not closed, held,
  question, waiting-for-door, paused or driving runs. The context is capped at
  24 KiB, redacted, and carries no transcripts. Redaction is a heuristic, not
  a guarantee: it labels the home/repo/issue paths, scrubs recognized absolute
  Unix/Windows paths (spaced quoted paths and absolute paths in URL query
  values included), strips URL credentials, and masks secret query values,
  common token/password/key patterns (including JSON-quoted keys such as
  `"token": "…"` and JSON-escaped values) and private-key blocks; step ids and
  relative paths stay. When budget trimming drops an optional section (`rows`,
  `artifact_paths`, `session`, `repair`, `evidence`, `host_log`,
  `failed_step`), the JSON carries an `omitted` list naming it, kept through
  the minimal fallback. The result band appears read-only under the run head
  on any Run-tab screen (Run, Changes and Documents), with Copy/Dismiss. It
  never edits `.scratch`, the run record, sessions, gates, answers or retries,
  and writes no prompt or answer to Flow's logs; each terminal outcome writes
  one contentless tracing line (action id, outcome, duration). A run switch,
  pane close or window quit cancels the in-flight request. Agent's durable run
  record persists the prompt and result under `~/.warp/agent/runs/`, so the
  README discloses it.
- No run or client path launches the GUI. The titlebar **Open Warp Agent**
  action — like the About page's generic Open buttons — only opens it for a
  person and is not required for a run; it and Flow's own protocol-1 door are
  independent of this client.

## Invariants

- Markdown under `.scratch/<feature-slug>/` in the *target* repository is the
  only durable state. No database, nothing that exists only in memory.
- The engine decides from artifacts and gate exit codes, never from a model's
  opinion of itself. The one place a step's judgement moves a run is an
  **edge**: a trigger the engine reads from a *file or an exit code*, never
  the session's prose (ADR-0023). What a step declares it runs on is honoured
  exactly; an unavailable name blocks the step instead of substituting
  (ADR-0017).
- **A gate may act** — the bump moves the version and commits it on `main` —
  and its exit code is still all the engine reads (ADR-0019).
- The engine commits the issue folder, only that folder, only on `main`, at
  two points (`flow: issue` before the first step and `flow: done` when the run
  finishes) and inside each merge's squash commit. A task merge is one
  `flow: merge task NN (branch)` squash commit carrying the issue folder's
  record and the `Flow-Branch:`/`Flow-Tip:` trailers; there are no separate
  `flow: record` or `flow: resolve task NN` commits. It never force-pushes. A
  dirty working tree outside `.scratch/` is a refusal to start, not a warning.
- **A merge is a barrier**: it waits for everything in flight and starts
  nothing. Do not relax the dirty check to make the queue faster — the barrier
  is what makes it correct. Only a merge that lands a commit resolves a task.
- **A run cleans up after itself.** The engine owns the debris, so the template
  ends with a `cleanup` step rather than a repository script: it
  removes each merged task's worktree, force-deletes the branch it recorded
  (`-D`: a squash merge leaves no ancestry for `git branch -d` to accept) and
  prunes. It names `approve-result`, which names `summary` when that optional
  step is enabled — not the merge — so the closing report is written and read
  while the branches it describes still exist, and the branches go only after a
  person accepted the report (ADR-0021). Do not make it a sibling of the
  summary again.
- **A summary is deterministic engine work**: kind `summary`, not per task and
  never a harness session. It carries no skill, harness, model, effort, command,
  edges or merge policy, writes its `produces` path (default `summary.md`) from
  the issue folder's own records — spec title and risk, tasks and merged
  commits, changed files, gate evidence, review verdicts, repairs, questions
  and attempt counts — and the same folder always yields the same bytes.
  The shipped `summary` skill document and its `skill::NAMES` entry remain for
  old flows whose summary step is still `kind = "harness"` with
  `skill = "summary"`; validation accepts that legacy shape and runs it as a
  harness session. Every new flow uses kind `summary`.
- **The two human gates are `approve-plan` and `approve-result`.** Both are
  `question` steps with no skill. `approve-plan` carries an `answer_no` edge
  back to `analyze`, so a rejected plan is rewritten rather than parked.
  `approve-result` deliberately carries none: the work is already on `main`,
  so a `no` there blocks the run — and with it the cleanup — for a person to
  look at, which is why the engine reads a `no` with no edge as a block and
  never as permission (ADR-0023). An answer that is neither yes nor no blocks
  the same way with a repair naming it; it is never read as approval or as
  rejection (ADR-0023, D8). When an invalid or unrecognized answer blocks a
  question step, the engine reopens the bound question file to `state: open`
  (same `nonce`, `answer` removed) while keeping `waiting_question` /
  `waiting_nonce` binding, so a corrected answer in that same file is consumed
  on resume rather than ignored in favor of a new `questions/NN.md`.
- **Flow validation and authoring gates share one rule set**: `Workflow::validate`
  refuses `produces` targeting `run.md` or `workflow.toml` (and summary writes
  refuse engine-owned paths at runtime too) and step ids containing `-task-`
  (which would collide `<step>-task-NN` evidence/session file names).
  `prepare_with_flow` and `import_flow` also run `validate_runtime_readiness`
  (`REPLACE:` placeholders, `produces-collision`, `gate-timeout-zero`), and
  `prepare::missing_skills` is shared by `prepare`, `doctor` (`skill-missing`)
  and the flow editor's live validation and Save. The flow editor's `save()`
  also blocks zero enabled steps, unparseable `repo_map`/gate-timeout field
  drafts (`field_issues`) and a broken on-disk policy (`isolation_problem`,
  whose inspector offers **Remove isolation**), and refuses `save` while such
  drafts/policy problems exist. `set_kind` clears `disable_mcp` on non-harness
  kinds so the hidden switch never strands Save. Rerun from step un-completes
  the transitive downstream closure (`step_downstream_closure`), and an open
  task `**PR:**` merge refuses review reset/skip/rerun verbs.
- **One step is one folder**: two sessions in one checkout would fight over the
  index, so only `per_task` steps overlap. A run lock's owner line ends with
  `· issue <canonical-path>`; issue-specific `running:` fields on another
  issue are not treated as live when a different issue holds the lock.
  `run.md` with `status: paused` omits `running:` and records `paused_at:`.
- **A task's branch is recorded, not guessed**: the engine writes it on the
  task file's `**Branch:**` line and every later lookup reads that line.
- **The scheduler thread is the only writer of the issue folder**; workers do
  the session or the gate command and report back.
- **Every attempt keeps its own evidence.** `steps/`, `sessions/` and a step's
  produced artifact describe the newest attempt; the scheduler also copies
  each attempt's step evidence, session record and (when the attempt changed
  it) produced artifact under `attempts/` as `<name>-a<attempt>.md`,
  `<name>-a<attempt>-session.md` and `<artifact>-a<attempt>.md`. The summary
  still reads only the canonical records, so it stays deterministic. The
  suffix counts that step/task's attempts over the whole run, so a review that
  sends work back and runs again gets a new suffix even though the engine's
  window attempt resets to 1.
- **Analyze's plan must land in the issue folder.** Whenever the workflow has
  a `per_task` step, analyze's `Done` is refused with a repair naming
  `issues/` unless at least one task file exists there; a changed spec with an
  empty task list would let every per-task step read as done over no tasks.
  For a workflow without per-task steps, an analyze whose `spec.md` is
  unchanged on its first production (and has no earlier archive) is refused
  too, with a repair naming the absolute path. A later attempt may leave an
  already produced spec unchanged, and analyze may leave a person's `spec.md`
  unchanged when it cuts or rewrites task files.
- **A later review round reviews the delta.** When `attempts/` holds an earlier
  `review-NN-a<N>.md`, the review prompt names that archive and the `HEAD:` it
  recorded; the review skill tells the reviewer to verify those findings and
  review `git diff <that HEAD>..HEAD` rather than the whole branch, falling
  back to `git diff main...HEAD` when the recorded commit is not an ancestor.
- **The prompt names the issue folder by its absolute path.** A per-task
  session runs in its task worktree, so a relative `.scratch/<slug>` path would
  resolve there and a reviewer's artifact would land in the worktree instead of
  the main checkout's issue folder. `Runner` canonicalizes the issue folder
  once; the prompt, its attachment list and the task-file line all name that
  absolute folder.
- **The file is read downwards.** `depends_on` is omitted (every step before
  it), `[]` (a root) or a list. `Workflow::dependencies` is the one resolver;
  never read `step.depends_on` directly to answer what a step waits for.
- A lane the run never gave a job reads `skipped`, never `done`.
- A quit closes the door, stops the host and withdraws the endpoint, once
  however many times it is asked; the window's view holds a `QuitOnDrop`
  guard and `on_app_quit` is the second net, because gpui releases the view
  before it asks anyone to quit.

## Per-step MCP switch and parallel editor row

A harness step may set `disable_mcp = true` (default `false`, omitted from TOML
when false). Non-harness steps, `summary` and `cleanup` refuse it in both
`Workflow::validate` and `diagnostics` (`non-harness-disable-mcp`). In the
flow editor's step settings it is the harness-only **Disable MCP** switch
(`flow-step-disable-mcp` row, `switch-Disable MCP` control), and `diff_workflows`
reports `disable_mcp` as an execution change.

At run time `DoorHarness::run_step` reuses Warp Agent's runtime MCP switch over
the existing protocol-4 door: after `harness start` and before `harness create`
it calls `harness` method `mcp_set` with `{harness, directory, enabled: false}`,
and its RAII `McpRestoreGuard` calls `mcp_set` with `enabled: true` on drop on
every exit path (done, blocked, timeout, `?` error). If `mcp_set` fails — an
older Warp Agent host that does not publish `mcp_set`, or a harness adapter
without runtime MCP management such as `dsh` — the step fails closed and no
session is created. An explicit `ok:false` refusal from the door is clean and
sends no compensating `mcp_set`; uncertain transport/timeout failures run one
best-effort `mcp_set(true)` rollback before failing closed. `McpRestoreGuard`
retries passive reconnect on a dead socket without ever calling
`ensure_started`, and warns on stderr if restore still fails. The switch is runtime-only (no config file writes) and
workspace-scoped: Warp Agent passes `location[directory]` to OpenCode's
`/api/experimental/mcp/:server/disconnect|connect`, and Flow's one-checkout-one-
step rule plus per-task worktrees keep concurrent steps apart. Non-`disable_mcp`
steps never call `mcp_set`.

The step editor no longer draws the `Steps at once` (`max_parallel`) chip row;
`max_parallel` remains in `workflow.toml` schema and engine scheduling.

## Per-flow agent isolation

A flow may own one harness agent through a policy committed at
`.flow/agents/<agent-id>.toml` (`.flow/agents/` is not a flow slot). The policy
names the flow, the agent id (`warp-flow-<repo>-<flow>-<hash6>`, generated once
and stored, never recomputed), the revision it shares with the flow, the
harness steps assigned to the agent, an external-skill allowlist and six
deny-by-default capabilities (`web`, `subagents`, `workflow`, `plan_mode`,
`plugins`, `present`). The allowlist is `[]` (none), an explicit list of
kebab-case names, or the single wildcard `["*"]`; the wildcard means every skill
installed in the standard skill folders on the machine at plan time, and
`propose_policy` (the auto-proposal for new flows and Add isolation) sets it.
`isolation.rs` owns the schema, validation
and the two-file create/save; a save bumps the flow and the policy revision
together and rolls the policy back if the flow write fails, and it refuses a
second policy for one flow. The policy's `steps` and the workflow's
`step.agent` fields must agree exactly; a manually named agent that is not the
flow agent stays fail-closed at dispatch.

`prepare` pins a flow's policy beside its workflow pin at
`<issue>/agents/<agent-id>.toml`; a broken pinned policy refuses the run, and
an existing pin wins. `run.md` records `policy: <agent>@<rev>`. Agent names
must be `[A-Za-z0-9][A-Za-z0-9._-]{0,63}`, only on harness steps, trimmed, and
empty reads as unset.

`isolation::materialize` turns a policy into machine-local definitions:
`~/.config/opencode/agents/<agent-id>.md` (marker comment first; external
skills denied except the allowlist) and a DSH bundle under
`~/.warp/flow/agents/<agent-id>/dsh/` added to the `web` profile manifest as
`warp-flow-agent-<agent-id>`, its preset generated from the embedded DSH
`standard` preset snapshot (`dsh-standard.patch.yml`, DSH 0.3.0-rc.5) and
filtered by capability. The profile manifest is backed up and restored if
`dsh plugin --profile web install` fails. Per-machine approval and install
state live in `~/.warp/flow/agents/<agent-id>/state.json`; `apply` refuses an
unapproved agent, and a decline is remembered. The wildcard expands at plan
time with `available_skills`; it is never stored expanded in the committed
policy, so the policy stays portable. Explicit allowlist entries must resolve in
the standard local skill folders; the DSH preset mounts only a per-agent skill
root, and a wildcard that finds no installed skills mounts none and drops the
DSH skill plugins. A reinstall refreshes the skill snapshot; skill installs
after a plan do not rewrite global definitions on a passive path. A harness
whose config folder or profile is absent is skipped with a caveat, not an
error. Agents are live catalog data, never settings cache: `CatalogEntry::agents`
is not serialized.

At run time `DoorHarnessFactory::with_flow_agent` (attached by the app and the
CLI from `Prepared::policy`) installs a missing flow agent once when it is
approved, re-reads the harness's live agent list, and otherwise runs the step
as the harness default with a durable warning: `agent_fallback: step=agent` in
`run.md`, `agent_requested`/`agent_fallback: not-installed` in step evidence
(and its attempt copy), and the session record names the agent it actually ran
as. A manual agent the harness does not publish still blocks the step.

The app's `isolation_install` module is the one bridge to the machine: it
approves and materializes off the UI thread and turns a failed install into a
notice, never a lost flow. Creating a flow — **Add flow** in the composer or
the first Save of a fresh repository flow — auto-proposes the policy (every
harness step assigned to the agent, `skills = ["*"]`, every capability denied),
writes flow and policy together and installs the agent; the composer shows the
proposal on the draft card before Add. The flow-scoped editor's inspector
shows the policy, this machine's status and explicit **Install** / **Decline** /
**Remove isolation** / **Add isolation** actions.

The flow-scoped editor's **Edit with Agent** panel runs a separate isolation
session (never the drafting session) through `isolation_chat_host` and
`isolation::chat`: the prompt carries the flow, current policy, available
skills, earlier requests and the request; the session rewrites `policy.toml`
in a private temporary workspace; `accept_proposal` fixes the agent id and
flow, validates steps against the flow and explicit skills against the
available list (and accepts the single `["*"]` wildcard), and returns a
proposal. The panel shows a one-line change summary, and
**Apply to flow** saves it through `save_policy_and_flow` and installs it.
Nothing is applied without that press, and unsaved graph edits are never swept
into a session or an apply. `isolation_install` now owns the machine bridge
while `isolation_chat_host` owns the explicit isolation session turn.

The run screen shows a durable warning band when any latest attempt evidence
carries `agent_fallback`, naming the steps and the requested agent; it reads
the evidence, not transient UI state.

`Settings` → **Agents** lists every machine install (`installed_agents`). An
install whose repository, flow or agent policy no longer backs it is an orphan
(`orphan_reason`) and gets one explicit **Remove** (`uninstall_agent`); a live
install is a quiet fact. Nothing removes an orphan silently. `attach_agents`
asks an available harness for its agents again up to three times, 100 ms apart,
when the answer is an empty list (an OpenCode location can report none on its
first call); a failed request is not retried and a harness that does not
publish agents stays empty after one call.

Real-harness smoke (2026-12-26, opencode v2.6.7 and DSH 0.3.0-rc.5): an agent
with an explicit empty allowlist ran a real session that saw no external skills
while the default agent saw the catalog. After auto-proposal began granting
`["*"]`, `warp-notes`' `implement` flow (`warp-flow-warp-notes-implement-8c5d7a`,
revision 10) resolved 44 skills into 44 OpenCode allow rules and a 44-link DSH
skill root, and a real session listed five available skills. `warp-agent-cli
harness call agents` listed the flow agent under both `opencode-v2` and `dsh`,
and `dsh --profile web --dump-config` composed its preset with `skill-filesystem`
and `customSkillDirs`. `warp-flow-cli run … --dry-run` resolves it.

Any probe that exercises the real materializer must point `HOME`,
`XDG_CONFIG_HOME` and `DSH_HOME` at a scratch folder: the materializer honors
the two explicit env vars over `HOME`, so isolating only `HOME` can still write
the real OpenCode agents and DSH web profile.

## Tests

`cargo test --locked -p warp-flow` runs the app's probes and
`cargo test --locked -p warp-flow-core` the engine's tests. `warp-flow-core` is
a path dependency, not a workspace member, so **always run both**: a green
`cargo test --locked` alone says nothing about the engine.

No child spawn may open a console window on Windows: the release exe is
GUI-subsystem, so any console child spawned without `CREATE_NO_WINDOW` puts a
command window on screen (the scan loop's `lock::run_driver` git call used to
do that on every poll). Every direct spawn uses
`warpui_kit_platform::process::hide_console` (the shared suite helper, re-exported
in `crates/warp-flow-core/src/process.rs`) or the engine's `process::run`, which
sets the flag; `tests/spawn_guard_probe.rs` in both crates fails on an unguarded
shipped `Command::new`, with only user-asked file-manager launches and
Unix-only helpers allowed by name.

A flow `code` session (and a `fix-gates` session) is narrower than a developer
at the terminal: it runs only the narrow test target that proves its task's
`Done when` and the repository's format and lint/build checks for the project
it touched. The run's gate steps run the repository's own full checks after
the commit (the prompt names their commands), so the `code` session does not
repeat the whole suite. On a task branch it commits with
`WARP_VERSION_SKIP=1 git commit …`, so this repository's pre-commit hook does
not bump the version; the run's `bump` gate owns the version on `main`. The
skills are language-neutral and derive a repository's toolchain from its own
docs, manifests, CI and the flow's gate commands; the shipped
[`docs/flow-example`](docs/flow-example/) skeleton and the default menu use
`REPLACE:` gate placeholders, with recipes for Rust, .NET, Node/TypeScript,
Python and Go in `GUIDE.md`.

Flow harness steps run on the shared `opencode-v2` harness and its configured
agents; there is no flow-specific opencode profile or read-only reviewer
agent. The review skill still tells a reviewer to stay read-only and write only
its `review-NN.md` artifact under the issue folder's `.scratch/` in the main
checkout — the absolute path the prompt names. The retired
`reviewer_read_only` workflow field is accepted for old files but no longer
rewrites a review step's harness or agent. A failed harness session is
interrupted best effort before the step's retry, so a provider error never
leaves two sessions running beside each other.

The harness door's silence window is 900 s, longer than the harness shell
tool's 600 s timeout, so a hung command's own timeout returns to the session
before the engine cuts the turn. A timeout repair names the last running tool
and its command. Interrupt remains best effort: a shell tool that is already
running may outlive the interrupt, so the timeout window is the first line of
defence.

The shared build cache and the `.cargo/config.toml` kit override are in
[`local-setup.md`](../warp-suite/docs/agents/local-setup.md).

Gates run through `sh -c` with the environment of the flow process, not a
login shell. A launcher whose `PATH` omits `~/.cargo/bin` — for example a
headless tool shell whose `PATH` comes from mise — makes every `cargo` gate
exit 127 although the binary exists: `sh -c` never sources `~/.bashrc` or
`~/.cargo/env`. Run the flow with `~/.cargo/bin` on `PATH` (the desktop session
includes it) or have the workflow's gate commands prepend it.

A workflow's top-level `[env]` table applies to every gate command: every key
overrides the inherited environment except `PATH`, which is prepended to the
inherited `PATH` (so `sh`/`cmd` and git stay reachable). A gate step may carry
`command_windows` beside `command`; on Windows the override runs, on Unix the
default command does. The harness prompt names the enabled task-branch gate
commands and the `[env]` values, so a session learns the repository's own
toolchain from the flow instead of searching the filesystem for it.
