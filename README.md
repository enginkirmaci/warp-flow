# warp-flow

Takes a request — a feature, a bug, a change — and drives it to merged code:
distil it into an issue and the tasks it needs, write each task in its own
worktree, run the repository's gates, review it, bump the version, merge it,
and write the report a person reads afterwards.

Every step that needs judgement is a coding-agent session on
[Warp Agent](https://github.com/enginkirmaci/warp-agent)'s door; the engine
itself never calls a model. Flow's client speaks protocol 4 to Warp Agent's
headless runtime: a run dispatch resolves and starts the registered
`warp-agent-cli` companion on demand, while catalog and status reads stay
passive (watchers never start it either). The record lives in the target
repository as markdown under
`.scratch/<feature-slug>/`.

Part of the [warp suite](https://github.com/enginkirmaci/warp-suite). Rust and
GPUI.

The install bundle, the per-app release assets and the app table are in
[warp-suite's README](https://github.com/enginkirmaci/warp-suite#the-suite).

![Warp Flow: the Runs board — the repository scope list with 5 runs across 1 repository beside a seven-lane repository-row board holding two Triage and three Landed runs, under the title bar's Back, Ctrl-K search and run-status group](docs/screenshots/run.png)

## Run

```sh
cargo run -- --repo <path>     # the desktop app (repeat --repo per repository)
cargo run -- --version         # the family's support line, no window
cargo test -p warp-flow-core   # the engine
cargo test -p warp-flow        # the desktop app's headless probes
cargo run --bin warp-flow-cli -- run <issue-dir>   # drive a run from a terminal
```

A real run from the app or `warp-flow-cli` starts the registered
`warp-agent-cli serve` headlessly when no protocol-4 host answers; the Warp
Agent GUI is not required. `--dry-run`, catalog reads and other read-only
paths never start it. The titlebar's **Open Warp Agent** link opens the GUI
when a person wants its window.

The first build compiles the pinned crates.io GPUI stack (gpui 0.3.0) and takes
a while. It needs the usual Wayland/Vulkan development packages.

## What it does

The app is the process that drives a run, and it wears the suite's one shell:
a 76 rail of sections, one list — folded away and back by the title bar's
toggle or `Ctrl+\` — then the detail. Which list it is depends on the section.
The title bar also carries **Back** (`Alt+←`) through the window's in-memory
view history — disabled on a fresh board, and restoring the section, run, Run
tab, scope, filter, query, list visibility, per-run selections and scroll
offsets when popped — the section's search field (`Ctrl+K`: "Search runs,
repos, gates…" on Runs, "Search repositories…" on Repos, and no search in
Settings or About), and — when the scan has runs — one compact lane-status
group with an icon and count per non-empty lane. Those counts are the active
(non-archived) scan's, the same on every section and independent of scope,
filter, search or open run; activating the group opens a `Run statuses` popover listing each
non-empty lane's runs, and choosing one opens it with the Runs list retained.
Opening a run, switching section or Run tab, selecting a
step/task/file/document, opening the New run page or an overlay, or changing
scope while a run is open each leaves one view on the stack; closing an overlay
consumes that entry, and a filter change, search typing or scroll pushes none.
Typing in the search field filters the board's cards by title, id,
repository, lane word, current step and task (the Runs list keeps every
repository under a query and its unfiltered totals); on Repos it narrows the repository list
by name or path. Clearing the query restores every match, and Back restores the
query and the filtered view. `Repos` lists the repositories and opens the
selected one's flows: a **Back to repositories** head, the compact repository
strip, flow cards with a chip chain and an inline **New flow** composer; a card
opens the flow-scoped flow editor directly (there is no separate read-only
Flow detail page; the example preview reuses its read-only graph/inspector
body). **Back to repositories** opens the Runs board with All Repos scope; the
Repositories list itself has no All Repos row. The list is also where a
repository is added (on an **Add repository** page), starred, archived,
removed and opened in Warp Station. Its compact header holds the title, Add and
Refresh; there is no aggregate summary line or separate Sort row. The scope is
Warp Station's segmented control: `All`, `Needs attention`, `Favorites` and
`Archive` in one trough with live counts, all four always drawn (a zero count
included); pressing the active `Favorites` or `Archive` segment leaves it for
`All`. A small sort icon at the end of the row opens `Attention first / Updated
/ Name`. Band headers appear
only when the list has both Favorites and other repositories. A row's signal
line names waiting/blocked runs, its flow count and `uncommitted` only when the
tree is dirty, never a repeated `clean`. A right-click or the Menu key opens
the row menu (Open in Station — deep-linked to the repository — Open
flows, Copy folder path, Archive/Restore, Remove from repositories), and the
arrow keys walk the visible rows. Every Open in Station action — the row menu,
row hover, repository strip and flow-editor header — hands warp-station the
repository path; warp-station resolves path aliases before selecting it. Branch, changes, ahead/behind and issue
counts are deliberately not shown: warp-flow does not scan them here.

`Runs` is the repository scope list beside the seven-lane board. It is headed
by Runs, Refresh and the one filled **New run**, then the real `A of M need
attention · R runs · D dirty` line, the same `All / Needs attention / Favorites /
Archive` segmented scope, and a tools row under it holding only the right-aligned
`Sort: Attention first / Updated / Name` trigger (no Tag control; its menu lists
the three orders with the active one marked `↓`), like Warp Station's. The two
lists share that filter and sort state. An All Repos row, then
Favorites and Repositories bands hold the active repositories — one with no
runs says so, one whose scan failed shows its note — with its star, latest age
and state counts in words; a dirty repository adds `⚠ uncommitted`. Clicking
All Repos clears the scope; clicking a repository narrows the board to that one
row and titles it with the repository name. A right-click or the Menu key opens
the same row menu, whose **Open flows** moves to the Repositories section;
Archive is shared with Repositories and global: an archived repository leaves
both lists, the All Repos board and every run count, while the Archive chip
keeps it reachable and scopes the board to it. Below 1180 px the Runs list
folds away automatically without losing the stored visibility or width, and
returns when the window widens; the board keeps all seven lanes and scrolls
horizontally.

The board's seven lanes follow the flow: **Triage, Ready, Running, Waiting
on you, Blocked, Paused, Landed**. Its header shows the scope title, the visible
state summary in words, the visible run count and a filter (`All runs`, `Needs
you`, `Running`, `Landed`, with `Clear filters` while one is active). Rows are
repositories with at least one visible card; each begins with a sticky
repository cell (star, repository name, matching count and age) and holds its
cards in the lane cells. A card shows the run's title, its current step and
task (or an honest state word) and its lane cue; a Waiting on you or Blocked
card takes an attention edge and a running card shows a progress line, while
the other lanes stay borderless. No card invents an age, duration or pull
request. Cards and repository rows are keyboard reachable, the repository name
opens that repository in `Repos`, and a card opens its run with the Runs list
retained. A search or filter that hides every card says which it was (`No run
matches this search.`, `No runs match this filter.`, `No runs yet. A new run
starts in Triage.`), and the board's keyboard cursor skips empty cells.
A run whose engine stopped because the headless Warp Agent runtime was
unavailable carries `waiting_for: warp-agent` in `run.md`: it is a warning
about the environment, not a person's turn, so it stays in the Running lane
without a progress line and its run head shows an amber warning instead of
Waiting on you.

The runs list's **New run** is the one screen action that creates an issue
folder, and it is a page in the detail pane with the Runs list kept beside it.
The request becomes `.scratch/<slug>/spec.md`; the request's first line is the
run's title, and a folder already in use gets `-2`, `-3`, …. A real **source**
can stand in for the request: a local file chosen through the file picker or
dropped on the page, or a repository document — the repository's `README.md` or
a Markdown file under `docs/` — picked from the repository's actual files,
previewed at full size and removable like any other source. In a configured
repository, a prompt or at least one picked source enables **Create run**; with
no request the first source's title names the run and the brief still names the
chosen sources. Every source is copied into the folder's `attachments/` under a
unique name and listed in `spec.md`'s `## Attachments`: an image is embedded as
`![](attachments/<name>)` and any other file is a Markdown link to its copied
path with its mime beside it, so the spec shows the attachment and a step
session reads it where the request lives. The write is atomic: a failure
removes any partial folder and leaves the form with its content and an inline
error. Nothing executes until Start is pressed; the next scan lands the run in
Triage, and the window opens it with **Start run** in reach.

The page's **Run Setting** section sets the run's effort without editing the
flow. **Max effort** starts at the flow's own highest explicit effort and lists
every tier of the flow's merged effort ladder from the cached catalog. Moving it
N tiers raises or lowers every enabled harness step with an explicit effort N
positions in its own model's ladder, clamped at either end and marked when its
model lacks a tier or is already at an end; a step with no effort keeps the
model default and is not shifted. A collapsible **Breakdown** shows each enabled
harness step's model, the flow's effort and this run's effort before Create,
footnoting the gates, questions, merge, summary, cleanup and disabled harness
steps it leaves out. Create resolves the selected flow as before, applies the
same rule and pins the shifted graph into `.scratch/<slug>/workflow.toml`; the
repository's `.flow/` files are never written, and leaving the control at the
flow max pins the graph as declared. The catalog read is passive; without a
resolved flow, without explicit efforts, or when a model is not cached or the
models' ladders cannot be ordered together, the section says why and offers no
shift.

The run's head offers one verb at a time, decided from the record's own state:
**Start run** for a run with no record, **Resume** for a paused, failed or
answered one, **Retry gate** or **Retry step** for a blocked one — the word
follows what the blocked step is — and nothing at all for a finished one; it
also carries **Pause** and **Abandon** when the record allows them. A waiting
question's card owns its **Answer**, and a held result moves its one verb,
**Approve result**, to the Run tab's held card. A run this window is not driving
never shows the running spinner; a record left `running` with no worker behind
it offers **Resume** instead. `Ctrl+/` opens the keyboard reference, which lists
every key the window answers to, the title-bar Back and search included.
When the engine stopped because the headless runtime was unavailable, the Run
tab shows an amber warning naming the runtime and the step's Resume action
instead of an error or a question card. Resume starts the registered
`warp-agent-cli` companion on demand; when it is missing or old, the warning
names `warp-agent-cli start` and the update/reinstall path.

When a run is blocked, or the host's worker failed (`Phase::Failed`), Warp Flow
offers **Explain this failure**: the blocked card and the run-error band show
the **Explain with Agent** button, and the run's action menu carries an
**Explain this failure** row. It sends one bounded, redacted snapshot of the
run's own record — failure step, repair, attempt evidence, log rows and host
error, never session transcripts or note content — through Warp Agent's
protocol-4 runtime and shows the answer read-only in a band under the run head
on any Run-tab screen (Run, Changes and Documents), with **Copy** and
**Dismiss**. It never edits `.scratch`, the run record, a session, a gate, an
answer or a retry; a closed, held, questioned, waiting-for-door, paused or
driving run does not offer it. A missing companion disables the trigger with
its reason. Redaction is a best-effort heuristic, not a guarantee: it labels
the home, repository and issue paths, scrubs recognized absolute Unix and
Windows paths (including spaced quoted paths and absolute paths in URL query
values), removes URL credentials, and masks secret query values and common
token/password/key patterns — including JSON-quoted keys such as
`"token": "…"` and JSON-escaped values — plus private-key blocks; step ids and
relative paths are kept. When the 24 KiB context cap drops an optional section
(`rows`, `artifact_paths`, `session`, `repair`, `evidence`, `host_log` or
`failed_step`), the remaining JSON carries an `omitted` list naming it. The
prompt and result are persisted in Agent's durable run record under
`~/.warp/agent/runs/`, and Flow's own logs never carry the prompt or the
answer.

The one AI action that can add a flow is the flow view's **New flow**
composer: **Generate with Warp Agent** asks an external protocol-4 session for
a draft, optionally naming an existing flow from any repository as the
example (`repo / flow`, previewable). The session runs in an isolated temporary
checkout seeded from the repository and its current `.flow/`; it writes a draft
there, never the target. Warp Flow parses and validates the draft, and only
**Add flow** writes `.flow/workflow.toml` (first flow) or `.flow/<id>.toml` to the
target. Cancel, Discard and quit leave the target repository unchanged. This is
the only flow-authoring path that starts the headless runtime on demand;
catalog reads, flow detail and example previews stay passive. No skill or
template picker is shown.

The rail is `Runs`, `Repos`, then `Settings` at its foot. Opening a run puts its
three tabs in the run's head:

| Screen | What it is |
| --- | --- |
| Run | the run's workspace: the state focus or the one persistent **Waiting on you** question card, then the selected step's real record, beside a sticky Steps rail that toggles to the run's pinned flow diagram; a **Needs triage** run is one triage band carrying its editable `spec.md` instead of a separate entry-step record |
| Changes | the review desk: the task rail, the review bar with the real review actions, the selected task's file list and unified/split diff, and one confirmation dialog before every action |
| Documents | the issue folder's real markdown documents in a 240 px list beside a 760 px reader; engine files are read-only, person-owned files keep guarded Edit/Save |

The **Run** tab is a two-column workspace: the main column and the rail split
60/40 by default, with the divider draggable or movable from the keyboard
(clamped to a 25–60% rail) and the rail collapsible to a 56 px mini rail; the
ratio and collapsed state last for the session. The main column opens with the
state focus — or, while the run has an open question, the one **Waiting on you**
card above the selected-step detail, whatever step is selected — and continues
into the selected step and task's real record: what happened, the primary
document, the pinned gate's command and results, the selected task's changed
files with inline unified diffs, the step's other real documents and sessions,
attempts, and the log lines the record scopes to it. A section with no real
data is omitted and a missing file says so in one line; another task's files or
logs never appear. The rail lists every step of the run's **pinned** flow in
graph-derived phases with real `N / M done` progress (a flow that fits no
phase gets one Steps group); a step with no job reads `skipped` or "not run
yet", never done. Its Workflow view draws the same pinned graph read-only with
the selected step highlighted, selecting a node selects that step just as a row
does, and **Template** opens the run's matching repository flow in the editor
(or the repository default when it has no match). The
question card is the engine's approval in the UI: the two shipped gates offer
their real choices and consequences (Approve the plan / Send it back to
analyze; Approve the result / Hold the result). On the plan gate the prompt
field is itself the return path: writing what should change and pressing
**Send prompt to analyze** sends the answer `no: <prompt>` back to `analyze`
without picking a side first; a side chosen beside an optional note writes the
literal `yes` or `no` plus `: note`. The other approvals still require a side
before **Answer** is enabled — a note alone is not their answer. **Open brief**
shows the real planning or result evidence in a read-only dialog and can open
the same document in Documents. The question card is also keyboard- and
screen-reader-operable: when a question arrives, focus lands on its title so
the reader announces it. The card's controls are tab stops — **Open brief**,
the title, the approval sides, the prompt, **Answer** and **Abandon** — so
from the title Tab moves to the first side and Shift+Tab reaches **Open
brief**; the arrow keys move between the two approval sides, and Space or
Enter chooses. Focus
returns to the Run pane when the card closes; inside the pane Tab stays on its
controls, and Tab from the pane root still reaches the Runs list. The plan
card's text pairs clear WCAG AA in every palette, checked by a unit test in
`theme.rs`. The state focus is drawn from the record alone: a **Needs triage**
run is one quiet triage band with the state, the real first step, the editable
`spec.md` (whole file, explicit atomic Save, Start held while the draft is
dirty) and a footer naming the plan and **Start run**, with no separate
entry-step record; **Ready** and Needs info keep the request summary and
**Start run**; Running shows the current step/task and what the pinned graph
makes ready next, Blocked the recorded failure/repair and **Retry**, Paused
where it stopped and **Resume**, Landed only the real landing facts, and a
held result "The result is on hold" with **Approve result**.

The **Changes** tab is the review desk. A task rail of the real tasks — number,
title, intent, progress, file count and `+/-` diffstat — sits above the review
bar and the selected task's file list and diff; selecting a task scopes both and
pushes one history step, and a task with no files says so while the rail stays
visible. The bar offers only what the engine reports eligible for the selected
task, through the host's own eligibility query: **Approve result** at an open
result gate (the same `yes` answer the Run card writes) or in the durable held
state, **Request changes**, **Restart from code** and **Restore last good**.
Request changes requires a note; the engine records it as a numbered finding
under `findings/` and takes the review step's declared `verdict_changes` edge
and one round of its budget — a person's note and a model's `changes` verdict
share that budget. Restart from code un-completes the task's code lane and
opens a fresh attempt window while keeping the earlier rows, findings and review
artifacts. Restore last good resets the selected task's recorded branch to its
base, removes its worktree, leaves the run paused at code and starts no session;
nothing is pushed and `main` is never reset. Every action first opens one
confirmation dialog stating the real scope, the downstream steps derived from
the pinned graph, the real attempt and budget, and what is discarded or left
untouched; closing it sends nothing, confirming sends exactly one host call,
and a refusal is shown as the engine's sentence with no file, branch or worktree
changed. The three task-resetting actions are refused once a merge has started,
landed or is in flight, and a closed record offers no action (ADR-0027).

The **Documents** tab lists the issue folder's real markdown in one order —
`spec.md`, `tasks.md`, the task files under `issues/`, produced documents
(`summary.md`, `review-NN.md`, a plan, anything else a step wrote), `run.md`,
questions, sessions and repairs — beside the markdown reader; `workflow.toml`
and `attachments/` are not listed. Task lists render as read-only checkboxes.
Relative image links resolve from the issue folder, so an `attachments/<name>`
link in `spec.md` renders and stays linked when the same markdown is shown
from a task file or another issue document.
Engine-owned files are read-only; person-owned files (`spec.md`, `tasks.md`,
task files) show **Edit** only when the engine is idle and the folder's
permission allows it, otherwise they read Read-only with a one-line note naming
the owner. Edit opens the live markdown editor, Save writes atomically (a temp
file renamed beside the target), Cancel leaves edit mode without writing, and
an unsaved draft is kept per file when switching documents. Selecting a
document, or following **Open in Documents** from the Run evidence, pushes
history and restores the selection and scroll on Back.

`Repos` opens on the selected repository's flow view. The list's **+** and the
empty state open an **Add repository** page: typing a folder reads its real
facts — branch, working tree, sync, remote/owner, language/build, last commit
and README — before it is added, and the repository view keeps a compact facts
strip above the flow cards. The repository flow view does not paint the README
itself, whether or not the repository has flows; the New flow composer and
cards stay reachable below the strip. **New flow**
opens an inline composer above the cards with a suggested
first-flow or docs prompt that can be edited; a description asks Warp Agent for
a draft, optionally with an existing flow from any repository as the example
(`repo / flow`, previewable). Choosing an example row selects it; **View** opens
the diagram preview. A card opens the
flow-scoped **flow editor** for that exact flow: one page head — **Back to
<repo>**, the flow's name and `N steps · M gates · revision R` — and the
**Flow diagram** heading above its graph. The editor draws the flow's step
diagram as a graph of nodes and arrows — a node per step, an arrow per
dependency and a loop per back-edge, so a fork, a join and a loop are visible
as such. The file is read downwards: a step that names nothing waits for every
step above it,
`depends_on = []` is a root, and a list is exactly what the step waits for — so
a pipeline needs no `depends_on` list, and the shipped template names only its
explicit chains (the gates from `code`, the merge's repair steps and the close
from `merge`) (ADR-0018). A repository with no template opens on the default
menu: the shipped template's 15 steps in template order — `analyze`,
`approve-plan`, `code`, `version`, `format`, `lint`, `test`, `review`, `bump`,
`merge`, `resolve-conflict`, `fix-gates`, `summary`, `approve-result`,
`cleanup` — with every step off. The menu keeps both human gates and the
`summary → approve-result → cleanup` close; `summary` is the engine's
deterministic report (kind `summary`: it reads the issue folder and writes
`summary.md`, never starts a session); its four check gates and the bump gate
carry language-neutral `REPLACE:` placeholders (`REPLACE: the repository's
format check`, `… lint or build check`, `… test command`, `… version
consistency check`, `… version bump`) that the person or the **New flow**
draft fills with the repository's own commands — the shipped example guide
carries recipes for Rust, .NET, Node/TypeScript, Python and Go. A gate step
may carry `command_windows` for a Windows-only command, and a top-level `[env]`
table sets variables for every gate (its `PATH` is prepended to the inherited
one); the prompt names the task-branch gate commands and those variables to
the session. `merge`
names no conflict or gate-failure step while those steps are off,
because validation refuses a named step that is disabled. A step is added at
the front, after the selection or at the end, which is what decides what it
waits for; a step can be disabled, and its dependents then inherit its own
dependencies so the pipeline closes over it. An edge's exhaustion policy is
edited with the edge — `block` or `continue` — so `on_exhausted` is authored in
the same form as its trigger and budget. A
harness step picks its harness, model and effort from the headless runtime's
catalog — three selects beside the text fields, each cascading to the next,
with an empty choice meaning the engine's own — and the engine runs exactly
what the step names: a harness it does not publish is a step that stops at its
own boundary with a repair naming it, never a silent substitution (ADR-0017).
The catalog read is passive and never starts the runtime; its empty state names
`warp-agent-cli start` and the companion repair path. A harness the runtime
publishes but reports stopped is asked to start through the door before the
step is refused; one that still does not become available blocks with the same
repair. A harness step also carries **Agent**, picked from the pipeline's live
catalog: only agents the harness publishes as selectable are offered, and an
empty choice is the harness default. A flow can instead own one agent: the
flow editor's inspector has an **Agent isolation** section with the committed
policy, this machine's approval and install state, and **Install**,
**Decline**, **Add isolation**, **Remove isolation** and an **Edit with
Agent** chat; the chat runs its own session and shows a one-line change
summary before **Apply to flow** writes the policy. A flow with harness steps
gets its policy automatically on the New flow composer's **Add flow** and on
the first Save of a fresh repository flow; the draft card shows the proposed
agent before Add, and the auto-proposal allows every skill installed on the
machine at install time. A failed agent install never loses the flow or policy — it
leaves a notice. At run time a step whose flow agent is not installed on the
machine runs as the harness default and the run screen shows a durable warning
band naming the step and the requested agent. `Settings` is a list of groups —
Appearance, Notifications, Engine, Agents, Files and About: they hold the
reduce-motion switch, which run events the window announces (a question, a
block, a finished run) and whether the desktop hears them too, the door's state,
the flow agents installed on this machine (with an explicit **Remove** for an
orphan whose flow no longer carries its policy, so a policy deleted outside Flow
never silently uninstalls its definitions), where the app keeps its files, and
the version, while the About group is the family's About page, which takes the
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

![Warp Flow: the repository's flow diagram, with its back-edges and the step inspector](docs/screenshots/workflow.png)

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
person to look at. That `no` is a durable **held result**: the engine sets
`held_result: true` in `run.md`, records the gate's row as `held`, leaves the
run Blocked and starts no cleanup, so the branches, worktrees and summary stay,
and a resume does not ask the result gate again. The later **Approve result** —
on the Run page's held card or in Changes — is the only action that clears the
marker, records the gate `done` and lets the host continue to cleanup, while
the earlier question stays consumed with its `no` intact (ADR-0027). The
cleanup names the approval (not the merge and not the summary), so the chain is
`summary` → `approve-result` → `cleanup`: the report is written and read while
each landed task's branch still exists, the cleanup removes those worktrees
and branches afterwards, and the issue folder outlives the run while the working
debris does not (ADR-0020, ADR-0021). An approval question expects a yes or no
word: yes and no are recognised (case-insensitively, as the first word; a
rejection may carry its reason after it), and an answer that is neither is not
read as permission or as rejection —
the run blocks with a repair naming the answer (ADR-0023). The engine produces
only this yes/no `approve` kind for a question step today. Neither gate carries
a skill: a question is the engine's pause, not a session.

The four engine review actions are **Request changes**, **Restart from code**,
**Restore last good** and the held-result approval above; an open result gate's
**Approve result** is the ordinary `yes` answer to its question, not a fifth
action (ADR-0027). The engine owns an issue folder while it drives a run:
Documents refuses an edit then (one line says why), while the repository's
Workflow template may save — it validates before writing, and a run that is
already driving keeps the copy it pinned when it started, so a save reaches the
next run.

`warp-flow-cli` drives the same engine from a terminal (`run`, `status`,
`answer`, `--dry-run`); it is a second binary of this package, not a separate
package, and it is the way to run a flow on a machine with no window. A real
`run` uses the same run-dispatch autostart as the app: it resolves
`warp-agent-cli` beside the registered `warp-agent` and starts it headlessly
when needed; `--dry-run`, `status` and `answer` never start a host. The run's
attempt budget defaults to 3, is written to `run.md` as `max_attempts`, and is
read back on resume; `run --max-attempts N` sets a fresh record's budget, and a
flag that disagrees with an existing record is refused. `answer` addresses the
engine's numbered question-step files (`questions/<NN>.md`) and a harness
session's ask by its stem (`questions/ask-<step>.md`, or
`questions/ask-<step>-task-NN.md`), for example
`warp-flow-cli answer <issue> ask-analyze "Option 2: ..."`.

Not implemented today: `flow gc` (collecting old issue folders or a blocked
run's debris), the `pr` merge mode (a merge's `mode` is `local`), and question
steps of kind `select`, `multi` or `text` (the engine produces only the yes/no
`approve` kind for a question step; a harness session's ask is free text). The
review actions are app and host operations, not `warp-flow-cli` commands.

## What a repository carries

warp-flow keeps its own files in the repository's `.flow/` folder:

```text
<repo>/.flow/workflow.toml   the legacy/default flow, and the first flow
<repo>/.flow/<id>.toml       additional named flows
<repo>/.flow/agents/<id>.toml  a flow's agent policy (one per flow)
```

The legacy file's identity is its embedded `name`; a named flow's `name` is its
id, and both share one unique set, so a duplicate name or the reserved
`workflow` id is refused. A repository with no flows writes its first flow to
the legacy slot; later flows are `.flow/<id>.toml` at revision 1 (ADR-0028). No
manifest is kept. A gate is a step that carries its own command, folder and
timeout, and the merge policy is the merge step's fields — there is no second
file to keep in step with a flow. Each flow is read downwards: a step that
names nothing waits for every step above it, `depends_on = []` waits for
nothing, and a list waits for exactly those steps, so two steps with no
dependency between them may run at the same time, up to the flow's
`max_parallel` (ADR-0018).

`warp-flow-core`'s `flows` and `layout` modules own these paths and rules, so the
engine and the app cannot disagree about where a flow lives. A repository with
no flows gets `.flow/` when its first flow is added — by the editor's save or by
the New flow composer's Add flow.

A flow may also own one harness agent through a policy at
`.flow/agents/<agent-id>.toml` (ADR-0030). The policy names the flow, its agent
id (`warp-flow-<repo>-<flow>-<hash6>`), the revision it shares with the flow,
the harness steps assigned to it, an external-skill allowlist and six
deny-by-default capabilities (`web`, `subagents`, `workflow`, `plan_mode`,
`plugins`, `present`). `skills = ["*"]` is the auto-proposal's default: it
allows every skill installed on the machine at install time. An explicit list
allows only those names, and `[]` allows none. Flow and policy are written
together and
move to the same next revision; the `agent` fields on those harness steps must
equal the policy's `steps`, and a manual agent that is not the flow's stays
fail-closed. `.flow/agents/` is not a flow slot: discovery skips it and reads
the policy beside the flow.

On each machine the policy becomes harness definitions: an OpenCode agent at
`~/.config/opencode/agents/<agent-id>.md` and a DSH bundle under
`~/.warp/flow/agents/<agent-id>/dsh/` added to the shared `web` profile as
`warp-flow-agent-<agent-id>`, with its own preset and a per-agent skill root
when the resolved allowlist is non-empty (the wildcard expands at install time,
so a machine with no skills installed gets none). Installing needs one approval
per flow on
that machine; a decline is remembered, an explicit **Install** still works, an
absent harness config is a caveat, and a newer DSH base marks the install
outdated until **Install** is pressed again. The generated OpenCode file is
marked so removal never touches a person's own agent.

An issue folder keeps its own pinned copy beside its other artifacts
(`.scratch/<feature-slug>/workflow.toml`): that is the revision the run started
on, and it is the issue folder's file, not the repository's. A flow with an
agent policy pins it too, at `.scratch/<feature-slug>/agents/<agent-id>.toml`,
and `run.md` records `policy: <agent>@<rev>`; a broken pinned policy refuses
the run.

## The door

The app publishes a loopback door the way its siblings do
([ADR-0012](https://github.com/enginkirmaci/warp-suite/blob/main/docs/adr/0012-warp-flow-publishes-a-door-of-its-own.md)):
`~/.warp/flow/ipc.port` and `ipc.token`, token-authenticated NDJSON on
`127.0.0.1`, protocol 1. The verbs are `runs` (the board the window is showing
and the live runs), `run` (one issue folder's detail and phase), `answer`,
`pause`, `resume`, `abandon` and `subscribe` (run pushes, plus a contentless
board notification to re-ask `runs`); the `runs` answer carries the additive
`paused` lane value for a paused, question-free run. `ping` reports the app
(`warp-flow`), warp-flow's own wire protocol (`protocol`) and the document
schema version (`schema_version`); it does not report a binary version.

There is no start verb: starting a run is the app's own action. The contract is
in `warp-suite`'s
[cross-app contracts](https://github.com/enginkirmaci/warp-suite#cross-app-contracts),
and Warp Agent's Flow surface is its first client.

That is warp-flow's own board/takeover door and stays protocol 1. The outbound
client is separate: the engine connects to Warp Agent's protocol-4 door at
`~/.warp/agent/ipc.{port,token}`, requires `ping` to report protocol 4 from
`app: "warp-agent"`, rejects an old v3 or unknown owner with a named
`DoorUnavailable`, and starts the registered `warp-agent-cli` companion only
for run dispatch (resolved from the registered `warp-agent` executable; no
`PATH`, neighbour or GUI fallback). Flow creates its sessions with `harness
create` and prompts them with `harness send_prompt`, so they stay
external/client-owned; the engine, host driver and CLI never call `run-prompt`,
`open-workspace`, `new-chat` or the runtime's durable-run and adoption verbs.
The app's explicit **Explain this failure** action is the one read-only
exception: it uses the shared kit inline runner with `run-prompt` into
`general`, not a Flow session, and changes nothing. Missing companion,
spawn failure, an old door, timeout or a persistent auth failure before a
session exists remains `waiting_for: warp-agent`; a transport loss after a
session exists stays Flow's ordinary failed attempt. The titlebar's **Open
Warp Agent** link — like the About page's generic Open button — is an optional
person-facing GUI launcher; no run or client path launches the GUI, and the
link is independent of both doors.

## Where it keeps its files

| Path | What |
| --- | --- |
| `~/.warp/flow/settings.json` | the remembered repositories |
| `~/.warp/flow/ipc.port`, `ipc.token` | the door endpoint |
| `~/.warp/logs/` | the suite's shared rolling logs |
| `<repo>/.flow/` | the repository's flows |
| `<repo>/.flow/agents/<id>.toml` | the flow's agent policy |
| `<repo>/.scratch/<slug>/` | one run's record |
| `~/.warp/flow/agents/<id>/` | a flow agent's installed state, DSH bundle and backups |
| `~/.config/opencode/agents/<id>.md` | a flow agent's generated OpenCode file |
| `~/.dsh/profiles/web/package.json` | the shared DSH profile manifest (one `warp-flow-agent-*` bundle per installed agent) |

## Design

The design decisions are the engine's [`docs/adr/`](docs/adr/) — one record per
decision, from ADR-0008 to ADR-0030 and indexed in
[`docs/adr/README.md`](docs/adr/README.md); the family's contract decisions stay
in [warp-suite](https://github.com/enginkirmaci/warp-suite/tree/main/docs/adr).

## License

GPL-3.0. See [LICENSE](LICENSE).
