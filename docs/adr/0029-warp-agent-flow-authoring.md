# Warp Agent authors a flow in an isolated draft workspace

_Status: accepted. 2026-12-21._

## The decision

Warp Flow lets a person describe a flow and have Warp Agent draft it, without
adding a Warp Agent verb and without writing the target repository before the
person accepts the draft. The authoring contract lives in
`warp-flow-core::author`:

- `compose_prompt` builds a self-contained, non-interactive prompt from the
  shipped `docs/flow-example/SKILL.md`, `GUIDE.md` and `workflow.toml`
  (embedded with `include_str!`), the target repository and its existing
  flows, the person's description, the optional selected example TOML and the
  door catalog's harness/model/effort choices.
- `accept_draft` / `read_artifact` parse and validate the TOML artifact with
  the engine's own rules: `Workflow::parse`, `Workflow::validate`, at least
  one enabled step, shipped skills on enabled steps (the same check
  preparation applies), catalog harness/model/effort names with no
  substitution, and the `flow-store` id grammar for the proposed name. The
  accepted graph is normalized to `revision = 1`; a model-provided revision
  is ignored.
- `draft` drives one protocol-4 external session over an already-connected
  `DoorClient` in the established order: `harness start`, subscribe to the
  harness, `harness create` with the draft workspace as its directory, learn
  the session id from the push, narrow the subscription, `send_prompt`, wait
  for `idle`/error/timeout, interrupt on cancel or timeout, unsubscribe and
  close. It never calls `run-prompt`, `open-workspace`, `new-chat`, a durable
  run or adoption verb, never answers a question or grants an approval, and
  never launches the GUI. A stalled session is a timeout or cancel with an
  actionable error, not a prompt to the person.

No `based_on` field, manifest entry or flow id is added to the workflow schema:
the selected example's `repo / flow` label is transient result metadata, and
only the person's Add flow writes a flow, through
`warp-flow-core::flows::create_flow` (ADR-0028).

## Isolation expectation

The drafting session runs in an **isolated temporary checkout** that the app's
authoring host creates outside the target working tree and seeds with the
repository's current files and `.flow/` flows. The session's directory is that
checkout. The prompt states the target path is read-only context, tells the
agent to write only `.flow/workflow.toml` inside the workspace, and overrides
the shipped skill/guide instructions to write the target repository, show a
diff, wait for approval or ask the person a question. The workspace is
required to be outside (and not overlap) the target repository.

The core's own boundary is narrow and checkable:

- before the session starts, any file already at the expected
  `<workspace>/.flow/workflow.toml` is removed, so a flow seeded into the
  checkout cannot be accepted as a draft the agent never wrote;
- after the session, only that expected file inside the workspace is read; a
  symlink resolving outside the workspace is refused, and no other TOML in
  the workspace is consulted;
- the transcript, the prompt echo and the model's prose are never parsed to
  discover a flow: the TOML artifact is the only truth;
- nothing in `author` writes the target repository. The only workspace path
  it removes is the expected draft file above.

This is an isolation **expectation**, not an OS sandbox. As ADR-0026 records,
a harness session runs as a tool-using process under the same operating-system
user; the prompt and working directory do not prevent absolute-path writes or
file tools leaving the cwd. The host therefore hashes the target working tree
and its `.flow/` before and after drafting/cancelling, cleans the temporary
checkout on every exit path, and the Add flow is still the only write of a new
flow. Drafting requires a git repository root so there is a real checkout to
isolate; a non-git folder is refused rather than run unisolated.

## The ensure split

`author` takes an already-connected protocol-4 `DoorClient` and moves it in;
it never calls `ensure_started`, `DoorClient::local` or any process spawn. Only
the app authoring host's explicit **Generate with Warp Agent** action may call
the shared platform helper through `DoorClient::ensure_started()`, headless
and without launching the GUI. Reading repositories, flow lists, the catalog,
flow detail or previews stays passive. The drafting client is dropped on every
return path, closing the connection and any subscription the door still holds;
the teardown's interrupt and unsubscribe attempts are reported instead of
being silently ignored.

## Considered options

- **A new Warp Agent verb or a dedicated artifact/deliverable protocol**:
  rejected. The existing protocol-4 external session already carries a prompt,
  a working directory and a stream, and a new wire contract would move in one
  window with warp-agent for no property the artifact file does not give.
- **Installing or reading `warp-flow-example-flow` from `~/.agents/skills`**:
  rejected. A clean machine must work; the skill, guide and fallback example
  are embedded in the prompt. The example picker never offers the built-in
  skill as an entry; it is the hidden fallback when no example is selected.
- **Letting the session write the target flow directly** (as the manually
  installed skill does): rejected. The target would change before the person
  accepts the draft, an invalid graph could land in `.flow/`, and flow
  creation would bypass `flow-store`'s create-if-absent and id/uniqueness
  rules.
- **A durable run, `run-prompt` or session adoption**: rejected. Flow owns its
  sessions through `harness create`/`send_prompt`; a draft is not a run and
  must not appear in the owner's app as a workspace/chat row or be
  auto-continued or auto-answered.
- **Answering permission/question waits automatically**: rejected. Authoring
  is non-interactive by design; a stall is surfaced as a timeout/cancel and
  the session is interrupted, never granted an approval on the person's
  behalf.
- **Trusting the model's revision or name, or adding `based_on` to the
  schema**: rejected. A new flow is always revision 1, the name is checked by
  the `flow-store` id rules before it can be added, and a selected example is
  reference metadata, not a durable field.

## Consequences

The core authoring module owns prompt composition, artifact validation and the
session state machine; the app host (Task 09) owns checkout creation/cleanup,
the explicit ensure, progress/cancel/quit lifecycle and one active draft per
repository; the UI composer (flow-compose) owns the description/example/draft
state and calls `flows::create_flow` only on Add flow. The shipped
`docs/flow-example` documents remain the canonical embedded source and are not
rewritten by authoring. Existing run, CLI and door paths are unchanged, and
the source-scan invariants keep `ensure_started` out of UI/render/catalog/watch
paths while allowing it only in the explicit authoring host.
