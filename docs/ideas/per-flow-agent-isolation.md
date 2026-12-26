# Per-Flow Agent Isolation

## Problem Statement

A flow's harness steps run as whatever agent the harness defaults to, with that
agent's whole environment: every personal skill on the machine, the web tool,
subagents, the plugin market. Nothing in the flow or the repository says what a
flow's steps may see, and nothing keeps two flows apart. A personal skill's
instructions can enter a flow step's context; the same flow behaves differently
on a machine with a different global skill catalog.

How might a flow carry its own agent identity and its own permission policy in
the repository, so every machine materializes the same agent for the harness it
uses, and a run can never silently lose that isolation?

## Recommended Direction

One agent per flow, owned by a policy committed with the flow and materialized
per machine.

- **Policy in the repository.** `.flow/agents/<agent-id>.toml`, committed with
  the flow. It names the agent, the flow it belongs to, the steps assigned to
  it, the external skills it may use (an allowlist; `["*"]` means every skill
  installed on the machine at install time) and its capabilities.
- **Identity.** `warp-flow-<repo>-<flow>-<hash6>`, computed once at creation
  from the repository path and the flow id and then stored; never recomputed.
  One id is a valid OpenCode agent name and DSH preset id.
- **One truth for step assignment.** The isolation editor writes both the
  policy and `step.agent = "<agent-id>"` for the assigned steps. A step whose
  agent belongs to the flow's policy is resolved from the policy; the
  validator rejects drift between the two.
- **Machine materializer.** From that one policy it derives:
  - an OpenCode agent file `~/.config/opencode/agents/<agent-id>.md`, with
    `permission.skill` denying everything outside the allowlist and the tools
    of disabled capabilities denied;
  - a DSH bundle under `~/.warp/flow/agents/<agent-id>/dsh/` that adds a preset
    with the same id, built from the shipped `standard` preset's plugin list
    minus the plugins the policy disables.
- **One approval per flow per machine.** The flow-scoped editor's **Agent
  isolation** section names the policy and this machine's status; **Install**
  and **Decline** are the approval, and a policy created on this machine is
  approved by its creation. A DSH upgrade that changes the shipped plugin list
  does not silently rewrite installed agents: the flow marks them outdated and
  **Install** refreshes them. A policy that arrives from another machine shows
  **Install** / **Decline** the first time the flow is opened there; declining
  is remembered, and an explicit **Install** still works.
- **Creation includes isolation.** Both creation paths — the New flow
  composer's **Add flow** and the workflow editor's first save of a new flow —
  auto-propose the policy (every harness step assigned, base skills and
  capabilities), write the flow and policy together and install the agent.
  The composer shows the proposal on the draft card before **Add flow**; the
  editor shows it in the isolation section before the first Save. The
  dedicated **Edit with Agent** chat is a separate panel for an existing flow,
  not a step inside creation. Provisioning failure never blocks the flow: it
  is added with a durable notice.
- **Existing flows are opt-in.** A flow without a policy gets **Add
  isolation**. A flow with a policy but no local install gets the one approval
  when it is first used on the machine.
- **Run time falls back with a warning.** A step assigned to the flow's agent
  asks the harness's live agent list. Missing, and the policy is approved
  locally: materialize and re-check. Still missing: run as the harness's
  default agent and record a durable warning. A manually named agent that does
  not belong to the flow's policy stays fail-closed.
- **Revision and pin.** A run pins the policy into the issue folder beside
  `workflow.toml` (`.scratch/<slug>/agents/<agent-id>.toml`) and records its
  revision. An isolation edit bumps the flow's revision and the policy's
  revision together.

### Shape

Policy, as committed:

```toml
schema = 1
agent = "warp-flow-warp-notes-example-7f3a"
flow = "example"
revision = 3
base = "warp-flow@1"
steps = ["analyze", "code", "review", "fix-gates", "resolve-conflict"]
skills = []

[capabilities]
web = false
subagents = false
workflow = false
plan_mode = false
plugins = false
present = false
```

Everything not listed is denied. Core tools the flow needs (shell, files,
jobs, compaction) are always on. The auto-proposed skills allowlist is `["*"]`:
every external skill installed on the machine at install time is allowed
automatically, and the policy can narrow it to an explicit list or `[]`. Flow
skills still arrive in the prompt, not through a harness skill catalog.

**Isolation chat.** A new session (never the authoring/draft session and never
a run session) in a temporary draft checkout. It receives the current policy,
the flow's harness steps, the capability list and the available skills; it
writes a proposed policy file; Flow validates it and shows the diff against the
current policy. The person iterates in chat; the final approve in Flow's own
UI is what writes the policy.

**Durable run-time warning.** Three places, one fact:

1. `run.md` front matter `agent_fallback: <step>=<agent-id>, ...`, written once
   per step that fell back and replayed on resume.
2. The step's evidence (`steps/<step>.md` and `attempts/<step>-a<N>.md`): the
   agent that actually ran, the agent asked for when they differ, and the
   reason word.
3. The app: a warning band on the run, a marker on the step row, and a warning
   on the flow when its agent is not installed on this machine.

Machine state at `~/.warp/flow/agents/<agent-id>/state.json` holds the approval
and the last installation result, so the flow can be warned about before a run
starts. It is a cache, not run history.

## Assumptions

- The flow is the right unit of isolation; roles inside a flow do not need
  separate agents. One agent per flow is enough for the first version; the
  policy is written so roles can be added later.
- The two personal harnesses are OpenCode (v1/v2 compatible agent files) and
  DSH (agent presets from bundles); `warp-agent` is not changed in this work.
  The door already lists agents and accepts an `agent` on `harness create`.
- A flow's identity and its agent's identity are stable in git: the id is
  stored in the policy, never recomputed, so every clone gets the same agent
  name.
- Flow skills are embedded in the prompt by the engine; removing external
  skill catalogs does not break a flow.
- Installing a DSH preset requires touching the shared `web` profile's
  manifest once per machine per flow; the approval sheet makes that explicit.
- A warning plus the harness default is better than stopping a run when an
  agent definition cannot be installed.

## MVP

1. Core policy: parse, validate, write, discover; `.flow/agents/` discovery
   with one policy per flow; drift validation against `Step.agent`.
2. Machine materializer for OpenCode agent files and per-flow DSH bundle
   install/uninstall, with plan → apply and a state file.
3. Run-time resolution: live agent check, materialize-and-recheck, durable
   warning and default-agent fallback for policy agents; fail-closed for any
   other named agent.
4. Pin the policy with the workflow; record its revision in `run.md`.
5. Isolation stage on both creation paths, the one-approval flow for policies
   from another machine, and the **Add isolation** / isolation-chat UI.
6. Catalog agents in the door read, Agent selector in the workflow editor,
   Agent shown in read-only flow detail, and authoring prompt awareness.
7. Tests: policy validation, materialization plan/apply in temp dirs, fallback
   evidence in run records, UI probes for the stage, editor and approval sheet;
   a smoke run with `opencode-v2` proving no external skills are visible and
   the flow prompt still works, plus a `dsh` smoke check.

**Implementation status (2026-12-26).** Engine, materializer, pinning,
run-time fallback, editor Agent selector, creation auto-provision, flow-editor
isolation actions, **Edit with Agent** chat and the run-screen fallback warning
are implemented with core tests and app probes (AGENTS.md "Per-flow agent
isolation", ADR-0030). Real smoke passed on opencode v2.6.7 (an explicit-empty
agent saw no external skills while the default agent saw the catalog; after
auto-skills, the warp-notes agent resolved 44 skills and a real session listed
five of them) and DSH 0.3.0-rc.5 (the web profile composed the preset with the
per-agent skill root and the live harness listed the agent); `warp-notes`'
`implement` flow carries `warp-flow-warp-notes-implement-8c5d7a` at revision 10.
Settings → **Agents**
lists every install and an orphan (policy removed or replaced outside Flow,
flow or repository gone) has one explicit **Remove**; a live agents read retries
a cold empty answer from an available harness.

## Not Doing

- Per-role agents inside one flow, or more than one agent per flow.
- Per-flow DSH profiles or multiple managed `dsh` servers (would need a
  `warp-agent` change).
- OS-level sandboxing or secrets isolation; this is skill and tool
  permissions at the agent level.
- Restoring the removed shared `warp-flow` / `flow-review` config: no global
  shared agent, no removed profile, no forced read-only agent.
- Changing the user's own DSH sessions or default preset; the per-flow preset
  is only added to the list.
- Auto-approval or auto-answering of Flow's human gates.

## Decisions

- **Capability set.** `web`, `subagents`, `workflow`, `plan_mode`, `plugins`,
  `present`, all default false, with `skills` as an allowlist. The auto-proposal
  sets `skills = ["*"]` (every installed skill at install time); explicit lists
  and `[]` remain available. No further capability in the first version.
- **DSH upgrade.** Manual refresh: the installed agent keeps working on its
  recorded base list; the flow page marks it outdated and **Install** refreshes
  it. No automatic re-materialization on a DSH version change.
- **Policy removed from git.** Explicit **Remove isolation** clears the flow's
  agent, deletes the policy and uninstalls the machine's files; nothing is
  uninstalled silently. A policy deleted outside Flow leaves its local install
  in place and Settings → Agents lists it as an orphan with an explicit
  **Remove**.
- **Isolation chat.** Catalog default harness and model, the same default the
  authoring draft uses.
- **`docs/flow-example`.** `agent` appears only in comments and examples; the
  generic skeleton stays valid on machines with no agent installed.
- **`warp-notes`.** Its flow gets isolation right after the warp-flow work, as
  part of the same effort, through the same Add isolation action.
- **Implementation checks, not product questions.** Whether the managed
  OpenCode server picks up a new agent file without a restart, and the exact
  v2 permission keys for `webfetch`, `websearch`, `task` and per-skill allow,
  are verified while implementing; if a capability cannot be enforced on a
  harness, the flow detail says so instead of pretending it applied.
