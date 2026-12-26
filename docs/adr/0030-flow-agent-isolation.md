# A flow may own its harness agent through a policy in the repository

_Status: accepted. 2026-12-26. The engine, materializer, editor agent field and
run-time fallback are on `main`; the creation-stage isolation sheet and chat,
the flow page's isolation actions, the run warning band and real-harness smoke
installation are still pending (see `AGENTS.md`, "Per-flow agent isolation")._

A flow's harness steps run as whatever agent the shared harness defaults to,
with the whole personal skill catalog, the web tool, subagents and plugin
tools. Nothing in the repository says what a flow's steps may see, and the
same flow behaves differently on a machine with another global catalog. The
retired shared `warp-flow` agent and read-only `flow-review` agent tried to fix
this with a global definition; isolation must instead belong to the flow and
travel with it.

## Decision

One agent per flow, owned by a policy committed at
`<repo>/.flow/agents/<agent-id>.toml`:

- The agent id is `warp-flow-<repo>-<flow>-<hash6>`, computed once from the
  repository's canonical path and the flow id and stored from then on. It is
  never recomputed, so a clone names the same agent. Long parts are shortened
  to keep the id within 64 characters; the hash is always kept.
- The policy names its flow, the revision it shares with the flow, the harness
  steps assigned to the agent, an external-skill allowlist (empty by default)
  and six deny-by-default capabilities: `web`, `subagents`, `workflow`,
  `plan_mode`, `plugins`, `present`. Unknown keys are refused.
- The policy's `steps` and the workflow's `step.agent` fields must agree
  exactly. `Step.agent` is only legal on a harness step, is trimmed, has an
  ASCII name grammar, and is the one assignment truth at run time.
- A policy is created or saved together with its flow: both revisions move to
  the same next number, a stale flow revision refuses the save, and a failed
  flow write restores (or removes) the policy. A flow has at most one policy.

A run pins the policy beside its workflow pin at
`<issue>/agents/<agent-id>.toml`; a broken pinned policy refuses the run and an
existing pin wins. `run.md` records `policy: <agent>@<rev>`.

One machine materializer derives both harness definitions from that policy:

- OpenCode: `~/.config/opencode/agents/<agent-id>.md`, marked with a comment so
  uninstall can tell it from a person's agent. External skills are denied
  except the allowlist; `web=false` and `subagents=false` deny `webfetch`,
  `websearch` and `task`. Capabilities OpenCode cannot enforce are reported as
  caveats.
- DSH: a bundle per flow at `~/.warp/flow/agents/<agent-id>/dsh/`, linked into
  the shared `web` profile manifest as `warp-flow-agent-<agent-id>` and adding
  a preset generated from the embedded shipped `standard` preset snapshot
  (`dsh-standard.patch.yml`, DSH 0.3.0-rc.5). Plugins are filtered by
  capability; a non-empty skill allowlist mounts only a per-agent skill root
  containing links to the resolved skill bundles. The profile manifest is
  backed up and restored if `dsh plugin --profile web install` fails. A newer
  DSH base marks the install outdated; it is refreshed by an explicit install,
  not automatically.

Approval and failure policy:

- A machine needs one approval per flow. Approval and install state live in
  `~/.warp/flow/agents/<agent-id>/state.json`; `apply` refuses an unapproved
  agent and a decline is remembered. An absent OpenCode config or DSH profile
  is a caveat, not an error.
- At run time a step naming this flow's agent that the harness does not publish
  is installed once when the agent is approved, then re-read from the harness's
  live agent list. If it still is not available, the step runs as the harness
  default and the fallback is durable: `agent_fallback: step=agent` in
  `run.md`, `agent_requested`/`agent_fallback: not-installed` in step evidence
  and its attempt copy, and the actual agent (or none) in the session record.
- A manually named agent that is not this flow's agent stays fail-closed
  (ADR-0017). A failed provisioning attempt never blocks the run.
- Agents are live catalog data for the editor, never part of the settings
  cache.

## Rejected

- A global `warp-flow` agent shared by every repository: it cannot carry a
  flow's own policy and reproduces the retired config.
- Per-harness profiles or multiple managed `dsh` servers: they would need a
  `warp-agent` change; a preset in the existing `web` profile is enough.
- Fail-closed runs when an agent is missing: the flow is already committed and
  the warning keeps the intent visible; blocking the run would make a machine
  configuration error stop work.
- Caching agent lists in settings: a newly installed flow agent must appear
  without clearing the settings file.
