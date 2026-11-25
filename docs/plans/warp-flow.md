# warp-flow

_Status: design closed; S0–S6 done and their open tickets closed. Six grill
rounds; the build order below is accepted. A later round added the merge's
conflict step, the cleanup step and one analyze step that writes the plan
(ADR-0020–0022). This repository is the checkout; warp-suite links it at
`apps/warp-flow` and pins it in `suite.toml`._

Takes a request — a feature, a bug, a change — and drives it to merged code:
distil it into an issue and its tasks, write each task in its own worktree, run
the repository's gates, review it, and merge it into the main branch. Every
step that needs judgement is a harness session; the engine itself never calls a
model. When the run needs a person it writes a question and waits.

**Vocabulary** lives in [`GLOSSARY.md`](../../GLOSSARY.md#warp-flow): request,
issue, task, blocker, step, workflow, revision, run, attempt, gate, skill,
artifact, question, approval, repair.

## Decisions

1. **A new app, not a mode of warp-agent.** `warp-flow-core` holds the engine;
   `warp-flow` is a desktop app in the suite, with its own UI and its own door
   ([ADR-0012](https://github.com/enginkirmaci/warp-suite/blob/main/docs/adr/0012-warp-flow-publishes-a-door-of-its-own.md)).
2. **The engine never calls a model**
   ([ADR-0008](../../docs/adr/0008-the-engine-never-calls-a-model.md)). Every
   thinking step is a harness session driven over warp-agent's door
   ([ADR-0011](../../docs/adr/0011-warp-flow-reaches-harnesses-through-the-door.md)).
3. **The issue folder is the protocol**
   ([ADR-0009](../../docs/adr/0009-the-issue-folder-is-the-protocol.md)):
   `.scratch/<feature-slug>/` holds `spec.md`, `issues/<NN>-<slug>.md`,
   `workflow.toml`, `run.md`, `questions/<NN>.md` and `repairs/<NN>.md`. The
   engine advances by parsing them; there is no database.
4. **Workflows are declarative and revisable**
   ([ADR-0010](../../docs/adr/0010-workflows-are-declarative-and-revisable.md)).
   A run copies the default graph into the issue folder and reads it at each
   step boundary, so a change — by a person or by the engine — lands on the next
   step and never inside a running session. Every change appends a revision.
5. **Tasks are a dependency graph.** `analyze` writes `Blocked by:` lines, as the
   tracker already does (ADR-0022). A task starts only once every blocker has
   **merged**, because its worktree branches from `main`. Ready tasks run in
   parallel up to a per-repo budget (2 today); the merge queue is strictly
   serial.
6. **A lane is serial.** `code → gate → review` per task: the gates measure
   the branch first, a review asks for changes on a green one, and a changes
   verdict sends the work back to `code`, so the gates measure the fix too.
   Parallelism is across ready tasks, not inside one.
7. **Gates are discovered, then approved.** An agent reads the repository
   (markers, build files, CI if there is any) and proposes commands; a person
   approves them; the result is written into `.flow/workflow.toml` as gate steps
   and committed. A gate is a shell command, a working directory, a timeout and
   an exit-code meaning — nothing language-specific. No `ci.yml` is required.
8. **Tests are written by the code step.** The gate still runs the
   repository's own suite; agent-written tests are evidence, not a replacement.
   An existing test may change only with a reason tied to the spec, and deleting
   one, skipping one or weakening an assertion needs a person's answer.
9. **Merge is local and serial.** Rebase onto `main`, run the gates on the
   rebased result, `--no-ff` merge, push only if the merge step says so. A
   conflict is handed to the merge's conflict step, which resolves it on the
   task branch (never on `main`) and finishes the rebase there; the merge then
   retries, and its attempt budget bounds the rounds (ADR-0020). A merge with no
   conflict step, and a conflict whose resolver spent its budget, retries the
   identical rebase and blocks when the attempts are spent. No force-push, ever.
   A task branch with no commits of its own is a failed attempt, never a
   resolved task: the queue reports "nothing to merge" and the repair names the
   repository it measured, which is how a task written against another checkout
   stops the run instead of closing it on work that does not exist.
10. **Repair is bounded.** Three attempts per step. A repair may fix code, a
    malformed artifact, or insert a graph node; it may never weaken a test,
    change a gate, or edit the spec or its acceptance criteria. Repeating the
    same failed strategy stops the run instead of burning attempts.
11. **Questions are first class.** `approve` (yes/no), `select`, `multi`,
    `text` — asked by a step or by the harness agent mid-session, written to
    `questions/NN.md`, answered from either UI, written by warp-flow alone. A
    run paused on a question does not spend its wall-clock budget. An answer
    given to a run the answering surface is driving continues it — the answer
    is what the engine waited for — while an answer for a run being driven
    somewhere else is only recorded, and that driver continues it. One act, one
    button; and never two engines on one issue folder.
12. **Harness permissions are policy, not a person.** Inside a task worktree,
    edits and commands are allowed; writes outside it, network access, `push`
    and force operations become a question. Every automatic answer is written
    to `run.md`.
13. **The issue folder is committed to `main`**, and only that folder. Three
    points: `flow: issue <slug>` at run start, `flow: record <slug>` before a
    merge attempt, and `flow: resolve task NN` after a task lands. The commits
    run only while `main` is checked out, with hooks and signing off, so the
    target repository's own version hook never fires on the engine's writes and
    no other path is ever staged. Without them the merge queue would refuse its
    own run: writing `run.md` is what makes the main checkout dirty. A dirty
    tree outside the issue folder is still a refusal to start.
14. **The issue folder outlives the run; the working debris does not.** A
    merged issue folder stays with `Status: merged`; an explicit `flow gc`
    archives old ones. The run's own cleanup step removes each merged task's
    worktree and deletes its branch once the run has landed (ADR-0021), so what
    a person reads is the issue folder and the merge commits, not a checkout per
    task. A blocked run's debris is left alone; `flow gc` is the command for it.
15. **Dogfood order:** a warp-suite kit crate first (`cargo test -p …`, headless
    and fast), then warp-notes, then warp-flow itself.
16. **The checkout is a sibling, like every other app's.** This repository
    holds the app; warp-suite links it at `apps/warp-flow` and pins it in
    `suite.toml`. This reverses the earlier choice (a real directory inside the
    suite, with its `.git` in the tree): while the design was still moving, one
    checkout in one place was worth being the single exception in
    `link_apps.py` and in warp-suite's `apps/README.md`; once S4 landed the
    exception bought nothing the shared build did not already give, and it left
    this app as the only one that could not be opened from its own repository.
17. **The app may edit a run's files, but the engine owns them while it
    drives.** The screens write `spec.md`, the task files and
    `.flow/workflow.toml` — the issue folder is a person's working surface, not
    a read-only record — through one atomic writer (a temp file and a rename),
    because the engine and the two-second scan read those files at undefined
    moments. What differs is the permission: while this window drives a run, the
    artifacts screen is read-only with the reason on screen (the engine may be
    between a step's read and its write), while the workflow file may still be
    saved because the engine re-reads it at each step boundary by design
    (ADR-0010) — and it validates before writing, so a running engine can never
    pick up a graph it would refuse.
18. **The app is the process that drives a run.** `Runner::run` is blocking and
    owns `&mut self`, so it moves onto the app's background executor and the
    app publishes warp-flow's door from the same process
    ([ADR-0012](https://github.com/enginkirmaci/warp-suite/blob/main/docs/adr/0012-warp-flow-publishes-a-door-of-its-own.md)):
    the UI and the door are two clients of one engine, never two engines.
    `warp-flow-cli` stays as the headless driver for a run nobody else is
    driving. Pause, resume and abandon reach the loop through a value it reads
    at each **step boundary** — a pause stops between steps, never inside a
    session, and it leaves no artifact behind, so the issue folder keeps saying
    what happened rather than what someone asked for. A run the app did not
    start but sees as `running` is somebody else's: the app offers **Resume**
    (the same takeover `warp-flow-cli run` does) and never starts it on its own.


## The door contract (measured in S0)

The S0 spike ran the real door end to end twice; these are the rules a Rust
client must follow, not guesses:

- Auth is one line (`{"auth": token}` → `{"ok": true}`), protocol 3, token read
  before port; a wrong token closes the connection.
- **`send_prompt` carries the model and the effort.** `model` is a catalog key
  (`provider/name`) and `variant` is the effort; the `dsh` adapter applies both
  through `session/selectModel` before the turn starts. A step that names no
  effort sends no `variant`, so the model's own default stands (ADR-0017).
- **Subscribe before create.** `harness create` never returns the session id —
  `id` is the reserved framing field and the payload's `id` is dropped — so the
  id is learned from the first `session-changed` push that names the new title,
  then the broad subscription is narrowed to that session. `dsh` announces
  creation as `session-changed`, not `session-created`.
- **`part` frames are snapshots, not deltas** (replace the text, never append),
  and the prompt itself echoes as a user `part`; the assistant text comes from
  `harness transcript` after `idle`, filtered to `role=assistant`.
- **Never call `open-workspace`.** `harness start` + `harness create` with
  `directory=<worktree>` works on a plain directory, needs no git repository, and
  adds no row to the owner's workspace list; `open-workspace` would add one per
  task worktree, permanently, and no door verb removes it.
- The door does no validation: `create` with a missing directory **creates it**.
  The engine validates the worktree itself before it asks for a session.
- Only a managed harness streams. `dsh` is managed and app-scoped; `opencode`
  v1 is workspace-scoped (and disabled here), and `opencode-v2` is attached with
  no event pump on this path. Budgets are wide: a one-word prompt took 4.2 s and
  15.6 s on two runs. A turn's budget is a **silence** window (progress
  resets it) plus a hard ceiling, and either expiry sends `harness interrupt`:
  the first version capped the whole turn at 90 s, which killed every real
  analysis at the cap while it was still pushing part snapshots.
- Pushes are live only — no replay, `subscribe-overflow` means lost events — and
  some statuses are broadcast twice, so frames are deduped.
- `permission-asked` / `question-asked` pushes and `reply_permission` /
  `reply_form` methods exist, and `dsh` advertises both capabilities, so the
  engine can answer permissions by policy and escalate questions.
- There is no system-prompt channel: a skill rides in the prompt text, and the
  engine inlines the whole document — a name alone leaves the session hunting
  the filesystem for text nobody shipped.

Two small fixes are worth asking warp-agent for: return the new session id under
a non-reserved key (e.g. `session`) in the `create` reply, and give attached
harnesses the same event pump — neither blocks S2.


## The workflow file (`.flow/workflow.toml`)

Every repository warp-flow drives carries one in its `.flow/` folder. It is the
repository's only flow document: a gate is a step that carries its own command,
and the merge policy is the merge step's fields (ADR-0015).

```toml
schema = 3
name = "implement"
revision = 1
max_parallel = 2

[[step]]
id = "test"
kind = "gate"
command = "cargo test -p warp-notes"
cwd = "."           # relative to the worktree root
timeout_secs = 900  # default 900
per_task = true
depends_on = ["code"]

[[step]]
id = "merge"
kind = "merge"
per_task = true
mode = "local"      # local | pr
push = false
depends_on = ["test"]
```

Nothing in the file is language-specific: a gate is a shell command, a
directory, a timeout and an exit code, so a repository in any language is
covered by the same shape. The file is read downwards (ADR-0018): a step that
names nothing waits for every step declared before it, `depends_on = []` is a
root, and a list is exactly what the step waits for — so a pipeline needs no
`depends_on` list and only a fork names its parent. Two steps that wait for the
same thing may run at the same time, up to `max_parallel`. A step may be
`enabled = false`, in which case it never runs and
its dependents inherit its own dependencies. A harness step may also name what
it runs on — `harness`, `model`, `effort` — and an empty value is the engine's
choice: a managed harness (dsh first), its first model, the model's own default
effort. Dispatch resolves the three against the door's catalog when the step's
turn comes and refuses a name nothing publishes, so the record says what ran
(ADR-0017).

A merge step may name the step that resolves its conflict
(`on_conflict = "resolve-conflict"`, ADR-0020), and a `cleanup` step ends the
run (ADR-0021); both are declared in this one file like every other step.

## The graph

`analyze → approve-plan → [ready tasks: code → fmt → clippy → test → review] →
bump → merge → [resolve-conflict] → summary → approve-result → cleanup`, with
two node kinds the engine may still insert: `research` (when `analyze` finds an
open question) and `repair` (after a failed attempt). The conflict step is
declared and named by its merge, not inserted (ADR-0020); the cleanup is a step
like any other (ADR-0021). A run's state lives in `run.md`; the live view is the
graph itself.

`bump`, `summary`, `approve-result` and `cleanup` are not per task: they wait
for a per-task step, which means they run once, after every task has it. `bump`
moves the version before the queue lands anything; `summary` writes the run's
closing report; `approve-result` asks a person to accept it; `cleanup` removes
the working debris after that — it names the approval, which names the summary,
so the report is written and read before the branches it describes are deleted.

The engine runs a wave at once, bounded by the workflow's `max_parallel`, with
two rules that are not choices: two steps that would run in the same folder
never run together, and a merge step is a barrier — it waits for everything in
flight and starts nothing while it runs, because the merge queue refuses a
checkout with uncommitted work. The cleanup is engine work that never touches
the checkout, so the one-folder rule alone would let it run beside the summary;
the template puts the result approval between the two, so the report is written
and read first. A harness cannot serve two sessions, so each dispatched step
gets its own door connection.

## The UI

Rail of repositories → kanban board over the run lifecycle (Triage, Ready,
Running, Waiting on you, Blocked, Merged) → run screen with the workflow DAG,
the task dependency strip, step and attempt history, the harness session, and
the question cards. Plus artifacts (markdown with revision diffs), task & diff,
the workflow editor (diagram + forms + revisions), repos & gates, and settings.
warp-agent gets a Flow page that reads the same door and answers the same
questions.

The design language is the suite's: the five `warpui-kit-core` palettes, Inter
and JetBrains Mono, the 12/13/14/15/16/20/22 type steps, radii 6/8/10, one
filled primary per surface.

## Build order (accepted)

- **S0 — door round trip (done).** A throwaway client proved the seam; its
  measured rules are [above](#the-door-contract-measured-in-s0).
- **S1 — core (done).** `warp-flow-core`: the issue folder protocol, the graph
  interpreter, the task scheduler, gates and a fake harness. 44 tests, no
  model, no network. Two rules it settled: a **question step is an approval**
  until the schema grows `select`/`multi`/`text`, and **only the artifact
  resolves a task** — the engine books per-task steps but never writes
  `resolved` itself (the merge step in S2 does).
- **S2 — the full chain, CLI only.** In two halves that landed together:
  **S2a (done)** the door client and `DoorHarness` — subscribe before create,
  the session id from a push, the transcript as the answer, `interrupt` on a
  timeout; **S2b (done)** per-task worktrees through the kit and the merge
  queue — dirty `main` refused, rebase, gates on the rebased tree, `--no-ff`,
  conflict aborts, no force-push. **S2c (done)** the CLI (`run`, `answer`,
  `status`, `--dry-run`), gate steps in the graph, a `merge` step kind, resuming
  from `run.md`, and an end-to-end probe that drives a real throwaway
  repository to merged, resolved tasks.
- **S3 — the app shell.** **S3a (done)** the shell over the issue folders: a
  `lib.rs` probe boundary, a thin launcher, the versioned settings document,
  a background scan of every configured repository (2 s poll, no filesystem in
  a frame), the repository rail, a six-column board whose open question forces
  **Waiting on you**, and a read-only run detail pane. Six probes. The engine
  still has no host in the app, so `warp-flow-cli` stays the way to start a
  run. **S3b (done)** the run screen: `workflow.toml` as step bands in
  topological order with one lane per task for a per-task step, every row's
  state derived from `run.md` and the task files, the task dependency strip
  (`01 ∥ 02 → 03`) with the blocker rule in words, the whole attempt history
  grouped by step and task, and the open question answered in place — the one
  file the app writes, through core's atomic document write. Leaving the
  screen rather than ghosting it when the run disappears. Eight probes. The
  run **actions** (start, pause, abandon, resume) wait for S4, because they
  need the engine in the app.
- **S4 — the engine host, its door and the Flow page.** **S4a (done)** the
  app drives runs: `Control`/`Signal` read at every step boundary, `Paused` and
  `Abandoned` recorded in `run.md`, `core::prepare` shared by the CLI and the
  app, a worker thread per issue folder (one run per repository), the dirty-tree
  refusal, the snapshot the door will publish, the run screen's Start / Pause /
  Resume / Abandon and the engine's own log lines. An answer to a run the app
  drove continues it. **S4b (done)** warp-flow's door:
  `~/.warp/flow/ipc.port` + `ipc.token`, protocol 1, the seven verbs of
  [ADR-0012](https://github.com/enginkirmaci/warp-suite/blob/main/docs/adr/0012-warp-flow-publishes-a-door-of-its-own.md) over
  the family's framing, `runs`/`run` served from the snapshot the window
  adopted (no second scan), `answer` through the host so both surfaces share
  one writer, and `subscribe` pushing a run whole but the board as a
  re-ask-please notification. Nine loopback probes. The quit path moved off
  the window entity, which never sees app shutdown in this gpui rev. **S4c
  (done)** warp-agent's Flow sheet over that door: one engine, two clients. It
  shows what waits on a person (the question, rendered as markdown, with the
  controls its kind asks for) and what moves (phase, the engine's own log, the
  verbs the phase allows), and it cannot start a run — that stays warp-flow's
  action. The client is `src/flow.rs` on warp-agent's existing net runtime with
  `absent` as a named state, so a warp-flow that is not running reads as "start
  warp-flow", never as a broken page.
- **S5 — the rest of the screens (done).** A run has six screens under the
  rail's `THIS RUN`: the run screen, **Artifacts** (the issue folder's documents
  in tabs, edited in place, saved atomically, refused while the engine drives
  the run), **Task & diff** (one task's branch, its worktree, its files and the
  patch through the kit's renderer, from `core::diff`), **Workflow** (the graph
  as rows with an inspector, validated and saved as a new revision through
  `Workflow::write`/`save`), **Repos & gates** (the window's repositories with
  add/remove, and the graph's gate steps edited, validated and runnable once
  through `gate::run_once`) and **Settings** (reduced
  motion persisted beside the repositories, the folders, the door's state, the
  version). The screens are entities behind `ui::screens`' one seam, so each
  loads what it shows on the background executor and none of them writes a file
  any other way than the seam's atomic writer.
- **S6 — release (done).** `github.com/enginkirmaci/warp-flow`, public, released
  as **v0.1.20**: the Linux tarball (binary, desktop entry, eight hicolor sizes
  and the scalable icon), the Windows portable zip with `warp-flow-cli.exe`
  beside the app, and the per-user Inno Setup installer, plus `SHA256SUMS`. The
  assets are `packaging/{linux,windows}` in the app repository and
  `.github/workflows/release.yml` builds them from that checkout alone — the kits
  come from the pinned public tag, so no read token is needed. `suite.toml` pins
  the tag, so `link-apps.sh` owns the `apps/warp-flow` link (the hand-made
  symlink is gone) and the suite build and suite release assemble the app like
  the other five. warp-agent moved to v0.1.45 in the same window: its Flow sheet
  reads warp-flow's door, so the pair has to ship together.

## Skills (v1)

The documents ship **inside `warp-flow-core`** (`crates/warp-flow-core/skills/`,
embedded with `include_str!`), because a workflow names a skill and every
repository warp-flow drives would otherwise have to carry the same text. Six
are shipped: `analyze`, `code`, `review`, `bump`, `summary` and
`merge-conflict`. `analyze` writes the spec and the task files, because split's
work was the same discovery in a second session (ADR-0022); the `split` document
is gone, and a graph naming it is refused during preparation. `bump` stays
shipped only because warp-suite's template and a run's pinned copy still name
it: the graph runs the bump as a gate, `python3 scripts/bump.py`, now
(ADR-0019). `summary` closes the run: it reads the whole issue folder and writes
`summary.md`, the report a person who did not watch the run needs.
`merge-conflict` is the step a merge names for its conflict (ADR-0020).
`analyze-gates`, `merge` and `repair` are documents too, but only once a graph
runs them as sessions: `merge` is the engine's own queue today, and `repair` is
a future node kind. `research` and `prototype` are v2.

A workflow that names a document this build does not ship is refused during
preparation, naming the step and the shipped set, so a misconfigured graph
never spends a session's turn looking for it.

## Next

S2 — the full chain on a real repository, CLI only: the door client (built on
the measured contract above), per-task worktrees, real gate steps,
answering questions and resuming from `run.md`, and the merge queue. S1 left
these deliberately: re-reading `workflow.toml` at each step boundary, richer
question kinds, repairs that inject a graph node, the Windows gate, and
repairing a malformed artifact discovered mid-run.

## After the build

The four tickets S6 left open are closed: an
abandon for a run whose worker is gone (a resume worker born abandoned), the
board revealing the card under its cursor on both axes, each harness session
recorded as `sessions/<step>[-task-NN].md` and shown on the run screen, and a
repository added in the Repos & gates screen reaching the board without a
relaunch. What is left is small and named: live streaming of a running session's
`part` frames into that panel, and gate discovery as a harness step.
