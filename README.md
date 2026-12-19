# warp-flow

Takes a request — a feature, a bug, a change — and drives it to merged code:
distil it into an issue and the tasks it needs, write each task in its own
worktree, run the repository's gates, review it, bump the version, merge it,
and write the report a person reads afterwards.

Every step that needs judgement is a coding-agent session on
[Warp Agent](https://github.com/enginkirmaci/warp-agent)'s door; the engine
itself never calls a model. The record lives in the target repository as
markdown under `.scratch/<feature-slug>/`.

Part of the [warp suite](https://github.com/enginkirmaci/warp-suite). Rust and
GPUI.

The install bundle, the per-app release assets and the app table are in
[warp-suite's README](https://github.com/enginkirmaci/warp-suite#the-suite).

![Warp Flow: a running session-refresh run, its step-by-task matrix and the runs board](docs/screenshots/run.png)

## Run

```sh
cargo run -- --repo <path>     # the desktop app (repeat --repo per repository)
cargo run -- --version         # the family's support line, no window
cargo test -p warp-flow-core   # the engine
cargo test -p warp-flow        # the desktop app's headless probes
cargo run --bin warp-flow-cli -- run <issue-dir>   # drive a run from a terminal
```

The first build compiles the pinned crates.io GPUI stack (gpui 0.3.0) and takes
a while. It needs the usual Wayland/Vulkan development packages.

## What it does

The app is the process that drives a run, and it wears the suite's one shell:
a 76 rail of sections, one list — folded away and back by the title bar's
toggle or `Ctrl+\` — then the detail. Which list it is depends on the section.
`Runs` lists the runs, the board read downwards: one lane band per state the
issue folders fall into, the lanes that need a person first, and a scope menu
that picks whose runs it shows — every repository, or one. `Repos` lists the
repositories and opens the selected one's workflow graph; it is also where a
repository is added, starred and forgotten.

The runs list's **New run** is the one screen action that creates an issue
folder: the request becomes `.scratch/<slug>/spec.md`, its first line is the
run's title, and a folder already in use gets `-2`, `-3`, …. The next scan
lands the run in Triage, and the window opens it with **Start run** in reach.
Files attached to the request are copied into the folder's `attachments/` and
named in `spec.md`, so the step sessions read them where the request lives.

The run's head offers one verb at a time, decided from the record's own state:
**Start run** for a run with no record, **Resume** for a paused, failed or
answered one, **Retry gate** or **Retry step** for a blocked one — the word
follows what the blocked step is — and nothing at all for a finished one. A run
this window is not driving shows **Resume**, not a spinner. `Ctrl+/` opens the
keyboard reference, which lists every key
the window answers to.

The rail is `Runs`, `Repos`, then `Settings` at its foot. Opening a run puts its
four tabs in the run's head:

| Screen | What it is |
| --- | --- |
| Run | the workflow as a matrix — steps down, tasks across, one cell per crossing — the task chips, the question, the attempt history, the engine's log and the harness sessions each step recorded |
| Artifacts | the issue folder's documents: the plan and its edits, the documents steps wrote (`summary.md`, `review-NN.md`), the record, the sessions and the repairs, read in place and saved atomically where a person owns the file |
| Task & diff | the task's branch, its files and diff while the run holds them, and the run's gates with the outcome each last produced |
| Workflow | the revision the run uses, read-only: the template is edited in Repos › Workflow |

`Repos` is the window a person edits: its `Workflow` tab is the repository's
step graph with its revisions, drawn as a graph of nodes and arrows — a node
per step, an arrow per dependency and a loop per back-edge, so a fork, a join
and a loop are visible as such. The file is read downwards: a step that names
nothing waits for every step above it, `depends_on = []` is a root, and a list
is exactly what the step waits for — so a pipeline needs no `depends_on` list,
and the shipped template names only its explicit chains (the gates from `code`,
the merge's repair steps and the close from `merge`) (ADR-0018). A repository
with no template opens on the default menu: the shipped template's 14 steps in
template order — `analyze`, `approve-plan`, `code`, `fmt`, `clippy`, `test`,
`review`, `bump`, `merge`, `resolve-conflict`, `fix-gates`, `summary`,
`approve-result`, `cleanup` — with every step off. The menu keeps both human
gates and the `summary → approve-result → cleanup` close; its three check gates
carry repository-agnostic commands (`cargo fmt --all --check`,
`cargo clippy --locked --all-targets -- -D warnings` and `cargo test --locked`),
the bump gate keeps `python3 scripts/bump.py`, and `merge` names no conflict or
gate-failure step while those steps are off, because validation refuses a named
step that is disabled. A step is added at the front, after the selection or at
the end, which is what decides what it waits for; a step can be disabled, and
its dependents then inherit its own dependencies so the pipeline closes over
it. An edge's exhaustion policy is edited with the edge — `block` or `continue`
— so `on_exhausted` is authored in the same form as its trigger and budget. A
harness step picks its harness, model and effort from the door's catalog —
three selects beside the text fields, each cascading to the next, with an empty
choice meaning the engine's own — and the engine
runs exactly what the step names: a harness it does not publish is a step that
stops at its own boundary with a repair naming it, never a silent substitution
(ADR-0017). `Settings` is a list of groups — Appearance, Notifications, Engine,
Files and About: they hold the reduce-motion switch, which run events the
window announces (a question, a block, a finished run) and whether the desktop
hears them too, where the app keeps its files, and the door's state and the
version, while the About group is the family's About page, which takes the
section's whole width in place of the group list — a second press on the rail's
Settings item returns to the groups.

A step can also send the work back: `edges` is a list of back-edges, each
naming the step the work returns to (`to`), what makes it return (`when`) and
how many rounds it may take (`max`). The trigger is a word the engine reads from
a file or an exit code — `verdict_changes` from a harness step's artifact,
`gate_failed` / `gate_passed` from a gate's exit code, `answer_no` from a
question's answer, `blocked` from a harness step that could not finish — so the
tests failing can send the work back to the code, and a rejected plan can send
it back to the analysis (ADR-0023). The graph stays acyclic: the engine
un-completes the steps between the target and the sender and lets the ordinary
readiness walk go forward again. When a round would pass the edge's budget,
`on_exhausted = "block"` (the default) fails the step and stops the run.
`on_exhausted = "continue"` lets a success trigger finish as the step would have
without the edge, but never launders a failure or rejection: a spent
`gate_failed`, `verdict_changes` or `answer_no` edge keeps its consequence — a
failed gate is never recorded as passed and a rejected question is never
recorded as done (ADR-0023).

![Warp Flow: the repository's workflow graph, with its back-edges and the step inspector](docs/screenshots/workflow.png)

A harness session may stop and ask too (ADR-0025): the prompt tells every
session the shape of a question file, and a session that meets a decision only
a person can make writes one and stops instead of guessing. The engine records
a `waiting` row, starts no second session, and on the answer starts the step
again with the question and answer as inputs. The answer lives in the file, so
the run survives the app restarting. The prompt also names the request's
attachments when the issue folder has them: the files under
`.scratch/<slug>/attachments/`, read from the folder rather than from
`spec.md`, so a file a person drops there by hand reaches the next step too.

A merge step can name the step that resolves its conflict: `on_conflict` runs
that step in the task's worktree when the rebase conflicts, and the merge
retries. It can also name the step that repairs a failed per-task gate
(`on_gate_failed`): the gate measured the rebased branch, so retrying the same
merge cannot help until that branch changes (ADR-0024). A question asked by
either named step blocks the merge with a repair naming the open question, and
the next merge turn runs that step with the answer before trying the merge
again, so the question spends no merge attempt (ADR-0025).

The run has two human gates, and they are both `question` steps. The first is
`approve-plan`, right after `analyze`: a person reads the plan and the tasks it
cut, and a `no` sends the work back to `analyze` with the answer for another
round — the plan is rewritten, not parked (ADR-0022). The second is
`approve-result`, right after `summary`: a person reads the closing report and
accepts it, and only then does `cleanup` run; `approve-result` deliberately
carries no edge, so a `no` there blocks the run — and the cleanup — for a
person to look at. The cleanup names the approval (not the merge and not the
summary), so the chain is `summary` → `approve-result` → `cleanup`: the report
is written and read while each landed task's branch still exists, the cleanup
removes those worktrees and branches afterwards, and the issue folder outlives
the run while the working debris does not (ADR-0020, ADR-0021). An approval
question expects a yes or no word: yes and no are recognised
(case-insensitively, as the first word; a rejection may carry its reason after
it), and an answer that is neither is not read as permission or as rejection —
the run blocks with a repair naming the answer (ADR-0023). The engine produces
only this yes/no `approve` kind for a question step today. Neither gate carries
a skill: a question is the engine's pause, not a session.

The engine owns an issue folder while it drives a run: Artifacts refuses an
edit then (one line says why), while the repository's Workflow template may
save — it validates before writing, and a run that is already driving keeps the
copy it pinned when it started, so a save reaches the next run.

`warp-flow-cli` drives the same engine from a terminal (`run`, `status`,
`answer`, `--dry-run`); it is a second binary of this package, not a separate
package, and it is the way to run a flow on a machine with no window. The run's
attempt budget defaults to 3, is written to `run.md` as `max_attempts`, and is
read back on resume; `run --max-attempts N` sets a fresh record's budget, and a
flag that disagrees with an existing record is refused. `answer` addresses the
engine's numbered question-step files (`questions/<NN>.md`); a harness session's
ask (`ask-<step>.md`, or `ask-<step>-task-NN.md`) is answered in the app or by
writing `answer:` and `state: answered` into the file.

Not implemented today: `flow gc` (collecting old issue folders or a blocked
run's debris), the `pr` merge mode (a merge's `mode` is `local`), and question
steps of kind `select`, `multi` or `text` (the engine produces only the yes/no
`approve` kind for a question step; a harness session's ask is free text).

## What a repository carries

One file belongs to warp-flow rather than to the project, so it lives in a
folder of its own:

```text
<repo>/.flow/workflow.toml   the workflow template a run copies
```

It is the repository's only flow document. A gate is a step that carries its
own command, folder and timeout, and the merge policy is the merge step's
fields — there is no second file to keep in step with this one. The file is
read downwards: a step that names nothing waits for every step above it,
`depends_on = []` waits for nothing, and a list waits for exactly those steps,
so two steps with no dependency between them may run at the same time, up to
the workflow's `max_parallel` (ADR-0018).

`warp-flow-core`'s `layout` module owns the path, so the engine and the app
cannot disagree about where the file lives. A repository that has never been
driven has no `.flow/` yet: the first save from `Repos › Workflow` creates the
folder.

An issue folder keeps its own pinned copy beside its other artifacts
(`.scratch/<feature-slug>/workflow.toml`): that is the revision the run started
on, and it is the issue folder's file, not the repository's.

## The door

The app publishes a loopback door the way its siblings do
([ADR-0012](https://github.com/enginkirmaci/warp-suite/blob/main/docs/adr/0012-warp-flow-publishes-a-door-of-its-own.md)):
`~/.warp/flow/ipc.port` and `ipc.token`, token-authenticated NDJSON on
`127.0.0.1`, protocol 1. The verbs are `runs` (the board the window is showing
and the live runs), `run` (one issue folder's detail and phase), `answer`,
`pause`, `resume`, `abandon` and `subscribe` (run pushes, plus a contentless
board notification to re-ask `runs`). `ping` reports the app (`warp-flow`),
warp-flow's own wire protocol (`protocol`) and the document schema version
(`schema_version`); it does not report a binary version.

There is no start verb: starting a run is the app's own action. The contract is
in `warp-suite`'s
[cross-app contracts](https://github.com/enginkirmaci/warp-suite#cross-app-contracts),
and Warp Agent's Flow surface is its first client.

## Where it keeps its files

| Path | What |
| --- | --- |
| `~/.warp/flow/settings.json` | the remembered repositories |
| `~/.warp/flow/ipc.port`, `ipc.token` | the door endpoint |
| `~/.warp/logs/` | the suite's shared rolling logs |
| `<repo>/.flow/` | the repository's workflow template |
| `<repo>/.scratch/<slug>/` | one run's record |

## Design

The design decisions are the engine's [`docs/adr/`](docs/adr/) — one record per
decision, from ADR-0008 to ADR-0026; the family's contract decisions stay in
[warp-suite](https://github.com/enginkirmaci/warp-suite/tree/main/docs/adr).

## License

GPL-3.0. See [LICENSE](LICENSE).
