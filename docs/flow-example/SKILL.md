---
name: warp-flow-example-flow
description: Builds a warp-flow `.flow/workflow.toml` for any repository by sampling the language-neutral 15-step example skeleton (analyze, approve-plan, code, version/format/lint/test gates, review, bump, merge, resolve-conflict, fix-gates, summary, approve-result, cleanup) and filling its gate commands from the repository's own toolchain (Rust, .NET, Node/TypeScript, Python, Go, or another). Use when the user wants a warp-flow flow for a repo, says "use the example flow", asks to create or adapt a flow from the Repos screen, or wants warp-flow's workflow applied to another project.
---

# warp-flow: sampling the example flow

This skill carries a working reference for a complete warp-flow pipeline:

- `workflow.toml` — the language-neutral 15-step skeleton. Its gate commands
  are `REPLACE: ...` placeholders; the step ids and pipeline shape are the
  reference.
- `GUIDE.md` — what every step is, the invariants to keep, the toolchain
  recipes (Rust, .NET, Node/TypeScript, Python, Go) and what to change for the
  target repository. Read it in full before writing anything.

This directory is the canonical copy, versioned in warp-flow at
`docs/flow-example/`. On another computer, install it by cloning/pulling
warp-flow and linking (or copying) that folder to
`~/.agents/skills/warp-flow-example-flow`:

```sh
ln -sfn "$(pwd)/docs/flow-example" ~/.agents/skills/warp-flow-example-flow
```

or, without the repository, copy this whole directory there under that name.

## Procedure

1. **Read the reference.** Read `workflow.toml` and `GUIDE.md` from this skill
   directory before inspecting anything else.
2. **Inspect the target repository (read-only first).** Find its real build,
   format, lint and test commands (AGENTS.md, README, CI files, manifests such
   as Cargo.toml, `*.sln` / `*.csproj`, `package.json`, `pyproject.toml`,
   go.mod, Makefile). Pick the matching recipe in `GUIDE.md` and verify every
   command against the repository — run it once on `main` if you can. Check its
   versioning convention (a version file, a bump script, none), whether
   `.flow/workflow.toml` already exists, and whether any run is active under
   `.scratch/`. Never edit an active run's pinned
   `.scratch/<slug>/workflow.toml`.
3. **Choose the gates.** Only keep a gate whose command you have verified
   exists in that repository; replace every placeholder with the repository's
   own command, in cheapest-failing-first order. Drop `version` or `bump` when
   the repository has no equivalent check or script, and rewire `depends_on` so
   no step names a missing one (the first kept gate then names `["code"]`).
   A missing script or tool fails the gate for the wrong reason. Never leave a
   `REPLACE:` placeholder in the draft.
4. **Keep the skeleton and its invariants** from `GUIDE.md`: the two human
   gates, `approve-plan` looping to `analyze` and `approve-result` with no
   outgoing edge, `cleanup` after `approve-result`, the merge barrier with its
   enabled repair steps, `per_task` flags, `push = false`. The shipped harness
   skill names are fixed (`analyze`, `code`, `review`, `merge-conflict`,
   `fix-gates`); the skeleton's `summary` step is the engine's `kind = "summary"`,
   not a harness step.
5. **Fill the repo-specific fields.** `name`, `revision` (`1` for a new file),
   `max_parallel`, gate `command`/`cwd`/`timeout_secs`, `harness`/`model`/
   `effort` (names warp-agent publishes; leave unset to let the engine choose;
   ask the user if the catalog is not available), and `produces` only if the
   skills need it. Do not put `skill`, `harness`, `model` or `effort` on a
   `summary` step: it is deterministic engine work and `validate` refuses them.
   Put a toolchain `PATH` or a shared variable in the top-level `[env]` table
   (its `PATH` is prepended to the inherited one), and use a gate's
   `command_windows` only when a Windows-only command is really needed; see
   `GUIDE.md`.
6. **Write the draft.** In Warp Flow's isolated New flow session, write
   `.flow/workflow.toml` inside the session checkout; the app validates it and
   adds it as the new flow. When running this skill manually in a chat, write
   `<repo>/.flow/workflow.toml` (the legacy slot); if the repository already has
   a legacy flow, the non-destructive choice is a new `<repo>/.flow/<id>.toml`
   with `name = <id>`. Show the proposed diff and get approval before replacing
   an existing file. A new file creates the `.flow/` folder.
7. **Validate.** Warp Flow's Repos screen validates before saving and refuses a
   graph the engine would refuse; tell the user to open the repository there
   and check the step menu. `warp-flow-cli run <issue-dir> --dry-run` prints
   the prepared plan without running anything when an issue folder is
   available.
8. **Report** a short table of the kept, changed and dropped steps and why,
   then tell the user to open Repos for that repository to review the flow card
   and **Open in workflow editor** / enable it.

## Rules

- **Never assume a toolchain.** A Rust repository is not the template for a
  .NET one; take every command from the repository's own docs, manifests, CI
  and the matching recipe. Commands run through `sh -c` on Unix and `cmd /C` on
  Windows: write commands that work in the target platform's shell, and set
  environment variables in that shell's syntax (`export PATH=...` on Unix,
  `set PATH=...` on Windows). If the flow shell lacks the toolchain, prepend
  its bin directory or use the repository's wrapper script; do not rely on a
  login-shell profile.
- Sample, do not clone blindly. The 15 steps fit a repo with per-task work,
  deterministic gates and a version bump. For a smaller repo, trim gates or
  `bump`, but keep the human gates, `summary`, `approve-result` and `cleanup`
  as described above.
- Never invent a gate command or leave a command that references a file the
  repo does not have, and never leave a `REPLACE:` placeholder. When a choice
  is genuinely unclear (versioning, timeout, model), ask one concrete question
  instead of guessing.
- The user's flow file is the only flow document; no second config file.
- Reply in the user's language.
- In Warp Flow's Repos view, **New flow** starts this skill in an isolated
  draft session and shows the validated draft for **Add flow**. The manual chat
  route remains when you want to run the skill outside the app: open a chat on
  the target repository (Warp Agent or DeepSeek Harness), then review the flow
  in Repos / Flow detail.
