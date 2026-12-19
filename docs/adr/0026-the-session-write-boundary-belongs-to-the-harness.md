# The session write boundary is the harness's

_Status: proposed. 2026-12-19. Records a residual risk and the architecture
that closes it; the boundary is not enforced until the harness follow-up
lands. It remains unenforced in this tree; closing it is a separate
cross-repository security follow-up with warp-agent and dsh, not part of the
audit remediation._

The engine treats `.scratch/<feature-slug>/` as its durable record and says the
scheduler thread is its only writer. That is a **correctness** rule, not a
trust boundary. A harness session runs as a tool-using process under the same
operating-system user as the engine, in the same repository, with no sandbox:
it can write `run.md`, `issues/NN-*.md`, `questions/*.md`, the pinned
`workflow.toml`, `repairs/`, `sessions/`, and anything else the user owns,
including git refs and the repository's own `.flow/workflow.toml`. The
"do not edit `run.md`" lines in the skills are advisory to a cooperative model.
The approval and branch checks added in `5b44dd4` make a forged record look a
particular way; they do not stop a session from writing the record.

## What the engine can and cannot control

- `StepRequest.workdir` is only the session's working directory. warp-flow
  hands it to the door as `directory`
  (`crates/warp-flow-core/src/door.rs::DoorHarness::run_step`), which sends it
  on `harness start`, `harness create` and `harness send_prompt`. warp-flow
  sets it to the repository root for a non-per-task step and to the task
  worktree for a per-task step (`prepare.rs`, `run/steps.rs::step_workdir`).
  It is not a chroot, a mount namespace, a user or an ACL.
- warp-agent's `harness create` parses only `title`, `parent`,
  `session_directory`/`directory` and the model choice
  (`../warp-agent/src/harness/call.rs`, `Call::Create`; `NewSession` in
  `src/harness/types.rs`). The dsh adapter forwards `request.cwd` to
  `session/create` (`../warp-agent/src/harness/dsh.rs::create_session` ->
  `src/dsh.rs::create_session`) and ignores the prompt's `agent`
  (`src/dsh.rs::send_message`). No door filter or launch flag selects a
  sandbox.
- dsh itself has the boundary dsh calls a sandbox: `read-only` and
  `workspace-write`, selected per session through the `sandbox/mode` knob
  (`@deepseek-ai/dsh-permission-presets`, the `permissionPresets/set` remote,
  or a profile's `permission` config). But warp-agent launches `dsh web` with
  no permission selection (`src/harness/dsh.rs::launch_args`/`launch_env`), and
  the profile in use on the review machine sets
  `defaultPreset: danger-full-access`. The dsh adapter exposes
  `permissions`/`reply_permission` for a person's runtime asks, but warp-flow's
  `DoorHarness` never calls either, so an `ask` policy would stall a step until
  the silence/turn ceiling rather than answer it.
- Even with dsh confined, `workspace-write` bounds writes by the session's
  current working directory plus explicitly registered roots, with no deny
  list. A non-per-task session's cwd is the repository root, which contains
  `.scratch/<slug>/`; a per-task session's cwd is a linked worktree while the
  engine's issue folder stays in the main checkout, and the files the engine
  owns are inside the folder the session must also write artifacts into.
  Excluding `run.md` or an answer file from a granted root is not expressible.
  dsh also reports enforcement as `full` or `partial` (Windows process
  confinement ignores extra roots; its file tools honor them), so any caller
  needing a real boundary must require `full` and fail closed otherwise.

## Why in-repo detection is not a boundary

Considered options inside warp-flow:

- **Tamper detection on engine-owned records.** Any durable baseline, digest
  or MAC lives in the same user-writable issue folder or git repository, and a
  session can rewrite it. A key kept only in process memory is lost on the
  resume that ADR-0009 requires, where the engine must trust the files on
  disk; a session can also make its edit after the engine's last check. The
  detector could catch a careless model, but anything it catches can be made
  to pass, so it must not be described as separation.
- **Engine-owned record separation.** Moving `run.md`, `sessions/` or
  `repairs/` into another directory of the repository grants nothing: the
  session can write the whole repository. Moving them outside the target
  repository breaks ADR-0009, the issue-folder protocol, the git record and
  the app's readers; and `workflow.toml`, task files and questions still sit
  in the session-writable folder.
- **Worktree or branch layout.** A worktree only changes cwd. The prompt hands
  every session the issue folder's absolute path, and a branch constrains git
  history, not filesystem writes. A session can leave its cwd or simply open
  the absolute path.

The engine should keep validating what it reads, but that is defense in depth
against malformed records, not a trust boundary.

## Required architecture

The boundary has to be enforced by the harness runtime, or by running sessions
under a different operating-system identity, and the issue folder's layout has
to give that enforcement two distinguishable regions. Concretely:

1. **warp-agent / dsh.** Add a per-session confinement request to the door's
   `harness create` (for example a sandbox mode plus writable roots), carry it
   in `NewSession`, and have the dsh adapter apply it to the newly created
   session *before* the prompt: select a dedicated preset with sandbox
   `workspace-write` and approval `never` (or let warp-flow reject every ask),
   verify the reported enforcement is `full`, and refuse the step if the
   sandbox is unavailable or `partial`. Never silently fall back to
   `danger-full-access`. Because warp-agent is a dsh client, per-session extra
   roots need either a host plugin that calls
   `ctx.sandboxPolicy.registerWritableRoot(session, directory)` or a
   profile-level `additionalWritableRoots` list; a profile overlay can also
   pin the default preset so a user's global `danger-full-access` choice does
   not reach warp-flow's sessions. Any other harness the door offers (opencode
   included) must provide an equivalent enforceable bound or refuse warp-flow
   sessions. Granting a git directory is not free: the dsh worktree grant
   covers `.git/hooks` and `.git/config` and is absent on Windows; the engine
   commits and merges in its own process, so a session should not need it.
2. **warp-flow's session workspace.** A confined session must not have the
   engine's issue folder inside its writable root. Run every harness session
   in a per-step/per-task worktree (never the main checkout), and make the
   session-written region a staging area whose contents the scheduler
   promotes into the issue folder, or a dedicated subdirectory that the engine
   never treats as authoritative. `run.md`, `sessions/`, `repairs/`, the
   pinned `workflow.toml`, and the engine's resolution state stay outside
   every granted root. This changes `run/steps.rs::step_workdir` and the paths
   in `prompt`, and needs an amendment to ADR-0009; the issue folder remains
   the human-readable record.
3. **Questions and answers.** A session must be able to raise a question and
   read its answer, but must not be able to write the answer. Let it write the
   ask into the session-writable staging area; the engine promotes it into an
   engine-owned question file, and the app/CLI/human edits that file outside
   every session grant. ADR-0025's prompt and protocol then name an answer
   path the session can read, not write.
4. **Task status and branch.** The analyze step legitimately writes task
   bodies; no session may author the engine's `resolved` state or branch
   record. If task files must stay under a session grant for analyze, the
   engine's authoritative status/branch lives in its own state, and the
   task-file lines become a published view.
5. **Permission asks in the door client.** While waiting for idle,
   `DoorHarness` should read `harness permissions` and reply `reject` to any
   request outside an explicit allowlist (or rely on a `never` policy), and
   surface the refused action as the step's blocked reason instead of waiting
   out the silence cap.
6. **Acceptance.** A real dsh probe in a temporary repository must show a
   session's bash and file-tool writes to an engine-owned file failing while
   an artifact write in its granted staging area succeeds, with the engine
   state byte-identical after the step; the probe must pass on Linux, and
   either pass on Windows or report the platform unsupported, never unconfined.
   warp-agent needs unit tests for door parsing, preset/root application and
   fail-closed enforcement; warp-flow needs tests for the staging promotion,
   the read-only answer path and refused permission asks.

## Residual risk until then

Every session can do anything the user can do. It can rewrite `run.md` and
task statuses (for example to mark tasks `resolved` and skip merge or gates),
edit the pinned workflow that a resumed run loads, plant a waiting row plus an
answered question to approve itself, forge repairs or session reports, change
gates and tests, and write git refs. The current in-engine checks narrow the
shape a forged record must have and remain worth keeping, but the issue folder,
the repository and the engine are one trust domain. Runs should only be given
repositories and tasks the user is prepared to let the session's user modify;
for untrusted work, use an external VM/container with a dedicated user, which
requires the harness process itself to run under that identity (not available
today).
