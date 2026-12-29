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
repos, steps…" on Runs, "Search repositories…" on Repos, and "Search settings…"
in Settings and About), and — when the scan has runs — one compact lane-status
group led by the worded `N needs you` count (Waiting on you + Blocked as one)
and an icon and count per remaining non-empty lane; below 1180 px it compacts
to that attention entry (or the run total), and the title bar drops the family
links, folds search to an icon and keeps New run and Refresh reachable while
the Runs list is folded away. Those counts are the active
(non-archived) scan's, the same on every section and independent of scope,
filter, search or open run; activating the group opens a `Run statuses` popover listing each
non-empty lane's runs, and choosing one opens it with the Runs list retained.
`Ctrl+P` opens one grouped command palette (runs, repositories, flows,
sections and eligible actions), while `Ctrl+K` remains the section's own
filter; `Ctrl+Shift+A` opens the contextual action panel for the selected run,
flow or file, with the run verbs chosen from the same eligibility plan and
destructive verbs marked and confirmed. `Ctrl+1`, `Ctrl+2` and `Ctrl+3` open
Runs, Repos and Settings. The last view (section, repository, open run and tab
and board lens) is remembered in settings and restored when it still exists;
per-run selections, query, scroll and list visibility stay session-only. The
rail, Back, list toggle, title-bar controls, status popover, Settings rows,
Documents rows, board filter and menus are keyboard focus stops with
Enter/Space, visible focus and focus return. `Ctrl+/` lists every key, including
`Ctrl+S` for the flow editor.
Opening a run, switching section or Run tab, selecting a
step/task/file/document, opening the New run page or an overlay, or changing
scope while a run is open each leaves one view on the stack; closing an overlay
consumes that entry, and a filter change, search typing or scroll pushes none.
Typing in the search field filters the board's cards by title, id,
repository, lane word, current step and task (the Runs list keeps every
repository under a query and its unfiltered totals); on Repos it narrows the repository list
by name or path. Clearing the query restores every match, and Back restores the
query and the filtered view. `Repos` lists the repositories and opens the
selected one's flows: a **Back to runs** head, the compact repository
strip, flow cards with a chip chain and an inline **New flow** composer; a card
opens the flow-scoped flow editor directly (there is no separate read-only
Flow detail page; the example preview reuses its read-only graph/inspector
body). A repository with no flows also offers **Create from default menu**
beside the composer and in its empty state: it opens the flow-scoped editor on
the legacy slot with the shipped default menu, without starting Warp Agent;
nothing is written until Save. **Back to runs** opens the Runs board with All Repos scope; the
Repositories list itself has no All Repos row. The list is also where a
repository is added (on an **Add repository** page), starred, archived,
removed and opened in Warp Station. Its compact header holds the title, Add and
Refresh; there is no aggregate summary line or separate Sort row. The scope is
Warp Station's segmented control: `All`, `Repos with work`, `Favorites` and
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
by Runs, Refresh and the one filled **New run**, then the real `A of M needs
you · R runs · D dirty` line, the same `All / Repos with work / Favorites /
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
state summary in words, the visible run count and a filter (`Attention First`,
`All runs`, `Needs you`, `Running`, `Landed`, with `Clear filters` while one is
active). The board opens on **Attention First**, which narrows it to the
Waiting on you and Blocked lanes so the runs that need a person are on first
paint at 940 and 1500 px; **All runs** restores the full seven-lane workflow
order. When nothing needs a person the board says `Nothing needs you right
now.` and offers **Show all runs**. The lane index under the board is sticky
and one roving keyboard control (Left/Right/Home/End, Enter to reveal a lane).
Rows are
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
**Request** is the first field; optional **Title** and **Slug** fields follow,
seeded from the request's first line (or the first source's title) and editable,
and the slug follows the title until it is edited. The request becomes
`.scratch/<slug>/spec.md`; without an override the first line names the run, and
a folder already in use gets `-2`, `-3`, …. A compact summary row states the
flow and run effort (`Flow: implement · Max effort: flow max`) with **Change**
to open the Flow and Run Setting controls, and a **How runs work** panel beside
a live **First run checklist** shows request → plan/approve → code, gates and
review → merge, summary and approve. A repository with no flows offers
**Set up the example flow**: one click opens the manual first-flow editor on
the legacy slot with the shipped default menu, starting no Agent session, and
nothing is written until Save. A read-only **Preflight** band lists the doctor's
collected findings for the checkout and selected flow — branch, `.scratch`
ignore, gate toolchain, run lock, agent policy — each with its reason and fix;
the same findings are what `warp-flow-cli doctor` prints, and the page's own
flow, placeholder and dirty-tree callouts cover those cases. A real **source**
can stand in for the request: a local file chosen through the file picker or
dropped on the page, or a repository document — the repository's `README.md` or
a Markdown file under `docs/` — picked from the repository's actual files,
previewed at full size and removable like any other source. In a configured
repository, a prompt or at least one picked source together with a resolved flow
to pin enables **Create run**; with no flows, an unreadable or broken flow set,
or multiple named flows and no picked flow, Create stays off, the page says why,
and **Create a flow first** (or **Open flows**) opens the repository's flow view.
A dirty checkout shows an uncommitted-changes warning beside the branch line,
because Start and Resume refuse a dirty tree outside `.scratch/`. With no request
the first source's title names the run and the brief still names the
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
Wherever the state offers Start, Resume or Retry, a read-only **Preflight**
band above it shows the doctor's blocking findings and warnings for that run —
the same `warp-flow-cli doctor` result — each with its fix, and an engine
refusal adds those fixes to its own sentence. An unapproved flow agent is
named there before the first session, with the steps that would fall back.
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
attempts, and the log lines the record scopes to it. The rail also opens a
**Timeline** derived only from the run's own record — `run.md` rows, the
latest and archived attempts, evidence, repairs, sessions and the pinned graph
— in **Timeline**, **Compact** and **Raw** presentations; an event selects its
real step and an artifact opens in Documents, and a missing duration or detail
reads `—` rather than being invented. While a step is genuinely driven, the
run shows its recorded start, elapsed time and the session id/status reported
by the runtime; a stale `running` record without a live driver says what was
last known rather than claiming to be live. The attempt budget is shown in the
run head and record. The gate record keeps its last-20-lines preview and, for
new runs, a bounded full redacted log under
`attempts/<step>[-task-NN]-a<N>-gate.log` that the Gate section can open or
copy; older records keep the 20-line fallback. A section with no real
data is omitted and a missing file says so in one line; another task's files or
logs never appear. The rail lists every step of the run's **pinned** flow in
graph-derived phases with real `N / M done` progress (a flow that fits no
phase gets one Steps group); a step with no job reads `skipped` or "not run
yet", never done. Its Flow view draws the same pinned graph read-only with
the selected step highlighted, selecting a node selects that step just as a row
does, and **Open flow** opens the run's matching repository flow in the editor
(or the repository default when it has no match). The
question card is the engine's human input in the UI: the two shipped gates offer
their real choices and consequences (Approve the plan / Send it back to
analyze; Approve the result / Hold the result), and a question step can also
declare `ask = "select"` (one choice from `options`), `ask = "multi"` (any
number of the options) or `ask = "text"` (free text). The card draws a single-choice list, a checkbox group or a text area for those, while the approval keeps its sides; **Answer** arms only when the answer is valid. A typed
question has no yes/no edge and proceeds to its dependents once a valid answer
is recorded; an answer that is missing, blank or not one of the options blocks
the run with a repair naming the shape and the allowed values, exactly as an
invalid approval does — there is no default, timeout or auto-answer. The
question file records `kind:` and `options:` beside the existing `asked_by:`,
`state:` and task fields. On the plan gate the prompt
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
visible. A review delta banner names the last reviewed commit (from the
archived review artifact's `HEAD:` line) and the real number of commits since,
or says honestly why it cannot; a findings rail lists the durable `findings/`
notes and review artifacts with file, line and round when present and opens
the related task, file or diff; and a selected step/task can show its previous
and current attempt evidence side by side. The bar offers only what the engine reports eligible for the selected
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
confirmation dialog stating the real scope, the affected downstream steps and
the real attempt and budget, what is reused and discarded, what remains on
disk/worktree/branch, and the post-merge limit before the click; closing it
sends nothing, confirming sends exactly one host call,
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
the diagram preview. A flow card's overflow menu offers **Rename**,
**Duplicate**, **Export**, **Import** and **Delete** (explicit confirmations;
rename and duplicate keep the policy's flow and agent identity consistent,
delete lists pinning runs and policy consequences and never uninstalls a
machine agent without an explicit choice), and the view carries a **Debris**
card listing engine-owned leftovers — recorded task worktrees and branches,
stale `.worktrees` entries and gate-cache leftovers — with a read-only scan,
per-item selection, a confirmation naming the exact items and a cleanup log at
`.scratch/gc-log.md`. A card opens the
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
from `merge`) (ADR-0018). In a repository with no flows, **Create from default
menu** opens the flow-scoped editor on the legacy slot with the default menu,
without an Agent session: the shipped template's 15 steps in template order — `analyze`,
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
carries recipes for Rust, .NET, Node/TypeScript, Python and Go. An enabled gate
whose command is still a `REPLACE:` placeholder is refused by validation at
Save and Add flow (a parked, disabled gate keeps its placeholder; the **New
flow** draft error names the unfilled gate steps). A gate step
may carry `command_windows` for a Windows-only command, and a top-level `[env]`
table sets variables for every gate (its `PATH` is prepended to the inherited
one); the prompt names the task-branch gate commands and the `[env]` keys —
never their values — to the session. `merge`
names no conflict or gate-failure step while those steps are off,
because validation refuses a named step that is disabled. A step is added at
the front, after the selection or at the end, which is what decides what it
waits for; a step can be disabled, and its dependents then inherit its own
dependencies so the pipeline closes over it; removing a step rewires explicit
dependents onto the removed step's resolved dependencies instead of silently
turning them into roots, and the editor's notice names the new waits. The
editor's page-level Save bar also answers to `Ctrl+S`, and **Discard** restores
the last saved graph. Unsaved edits are guarded on Back, **Back to <repo>**,
flow and repository switches, section switches, the Run rail's **Open flow**
hand-off and window close with **Save / Discard / Cancel**. A save is uncommitted
until committed and warns which live runs in the repository the clean-tree
rule will refuse to Start or Resume — by name when the scan knows them — until
`.flow/` is committed. The editor validates while a person types: a live
**Validation** list names every blocking or warning finding with its step or
field and a fix hint (the same collected `Workflow::diagnostics()` the CLI's
`lint` prints), and Save lists every blocking finding instead of stopping at
the first. **Undo** restores the previous in-memory graph edit, **Discard** the
last saved graph; each loaded or saved revision is snapshotted, so a revision's
**Diff** separates execution-affecting changes (model, harness, effort,
commands, dependencies, edges, budgets, merge roles) from metadata-only ones
and **Restore** copies that revision into the working copy as unsaved changes,
which a later Save appends as the next revision — history is never rewritten.
`[env]` rows and `repo_map` fields are structured inputs of the exact schema
fields (invalid numbers are blocking findings, an env-only save now bumps the
revision). A file that exists but does not parse opens in a raw TOML repair
mode that shows the parse error with its line and column, offers **Parse &
continue** to work on a repaired copy, and on explicit Save re-reads the file,
refuses if the bytes changed externally, then writes the next revision; a
failed parse never writes and the default menu is never offered over a broken
file. When the editor was reached from a run's **Open flow** and that run's pin
differs from the repository flow, a banner reads e.g. `this run pinned rev N ·
repository flow now rev M` with the execution-affecting and metadata-only
differences listed; the pinned copy is never rewritten. An edge's exhaustion policy is
edited with the edge — `block` or `continue` — so `on_exhausted` is authored in
the same form as its trigger and budget. A question step's inspector offers an
**Ask** choice — `approve`, `select`, `multi` or `text` — and an **Options**
row per value for `select`/`multi`; validation names a missing, duplicate or
malformed option (and an `answer_yes`/`answer_no` edge on a typed question), and
`ask`/`options` count as execution-affecting changes in the editor's diff. A
merge step's inspector offers **Mode** (`local` or `pr`) beside its **Push**
switch; validation refuses `mode = "pr"` together with `push = true`, naming
both fields, and `mode` counts as an execution-affecting change (an omitted
mode reads as `local` and is not reported as a change). A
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
policy's agent, assigned steps, skills (the `["*"]` wildcard or an explicit
list) and six capabilities, this machine's approval and install state, and **Install**,
**Decline**, **Add isolation**, **Remove isolation** and an **Edit with
Agent** chat; the chat runs its own session and shows a one-line change
summary before **Apply to flow** writes the policy. A flow with harness steps
gets its policy automatically on the New flow composer's **Add flow** and on
the first Save of a fresh repository flow; the draft card shows the proposed
agent before Add, and the auto-proposal allows every skill installed on the
machine at install time. Graph edits keep the policy coherent: a policy delta
lists harness steps that would join the agent, leave it (removed or re-kinded)
or stay outside it on a manual agent, and an explicit **Update policy to match
flow** (or **Remove isolation** / **Edit with Agent**) is required before Save
writes the flow and policy together at the next revision — a new harness step
never saves silently as a full-capability default. Machine installs are
serialized per agent with a stale-lock recovery and the skill root is swapped
atomically, so a run and an app Install cannot corrupt each other's state. A
failed agent install never loses the flow or policy — it
leaves a notice. Before a session would run without the flow agent, the Run
screen's preflight warns with the affected steps and fix; at run time a step whose flow agent is not installed on the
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

A merge step's `mode = "pr"` is opt-in (default `local`; ADR-0035) and needs a
git `origin` and an authenticated `gh`. In `pr` mode the merge pushes the
task's recorded branch without force, creates a pull request against `main`
(`gh pr create --head <branch> --base main`, reusing an existing PR for the
head instead of creating a second) and stops: the run is blocked with
`waiting for PR #N to be merged` and the task file records
`**PR:** #N <url> [head <sha>]` plus a `**Record:**` line. The engine never
merges, approves, enables auto-merge or polls; a person merges the PR. An
explicit Resume (or Retry) asks `gh pr view <N>`: while it is `OPEN` the run
waits with no failure recorded and no attempt spent; when `MERGED` the engine
fetches `origin main`, checks the PR merge commit is an ancestor of the base
and that the PR's head equals the recorded head, records `**Merged:**` and the
merged row and continues (the PR merge is what `verify_task_merge` accepts for
a task with a recorded PR); a `CLOSED` unmerged PR blocks with a repair naming
it. Push or `gh` failures block naming the command and its stderr and retry
without pushing twice or creating another PR. `mode = "pr"` with `push = true`
is refused by validation; passive paths never run `gh` or git network, and
cleanup never deletes the remote branch. While a task has an open `**PR:**`
merge, review reset/skip/rerun verbs refuse rather than rewinding a branch
whose PR is still open; on resume, a task branch whose local tip moved since
the recorded PR head is pushed again before `gh pr view` re-checks the PR.

The run lock lives in the repository's git common directory, so the main
checkout and every linked worktree share one lock and two engines cannot drive
the same repository at once; the lock's owner line names the pid, the invoked
program and when it took the lock, and a dead process's lock reads as free.
Run locks taken by the engine also record the canonical issue path on that
owner line so a stale `running:` row on another issue is never read as live.
Gate commands and the engine's timed git commands run in their own process
group: on timeout the engine terminates the whole group (then kills it after a
short grace) and keeps the gate's captured output bounded while the command
runs, so a noisy command or a surviving grandchild cannot fill the disk or hang
the wait. Restore last good writes the paused record and a record note naming
the restore before it resets the task's branch, so a failure or crash in
between leaves the paused record and the work instead of an unchanged record
with the work already gone (ADR-0032 has the full contract).

The engine's two record commits (`flow: issue` at the start, `flow: done` at
the close) are durable obligations: `run.md` carries `pending_commit: issue` or
`pending_commit: done` while the commit is owed, and the marker is cleared only
after the commit succeeds. A record whose close commit is owed is not closed to
the person (`closing`, not `done`); any load, resume or start retries an
outstanding commit before running a step, and detects a commit that already
landed instead of creating a duplicate. A task is settled only through a
verified merge: `**Status:** resolved` counts only when its `**Merged:**`
commit exists, is an ancestor of `main`, carries `Flow-Branch:` equal to the
task's recorded branch (local merge; PR mode per ADR-0035) and is backed by a
successful merge row in `run.md` (a flow with no merge step has no row to
write, so its git-verified merge commit is the whole check). A task that claims
`resolved` without that is reopened for its lane with a repair naming it,
replay drops a `merged` row whose merge does not verify, a closed record with
such a task is reopened to blocked on load, and cleanup never deletes a branch
whose merge is unverified. When a question opens (or a harness ask is
adopted), `run.md` records `waiting_question:` and `waiting_nonce:` and the
question file carries the nonce; an answer is read only from that recorded
path with the matching nonce — a newer or differently numbered answered file is
ignored, and legacy records without the binding keep the newest-file rule until
they next wait. `run.md` also records `pin_hash:` (SHA-256 of the pinned
`workflow.toml`) and, with a policy, `policy_hash:`; every load and resume
verifies them and refuses to drive when the pin was changed, naming the file
and leaving the record and pin untouched (ADR-0031 has the full contract and
its limits: the folder is still writable by a session, so this raises the bar
rather than sealing it).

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
the run blocks with a repair naming the answer (ADR-0023). A question step's
`ask` selects the shape: `approve` (the default, yes/no), `select` (exactly one
of `options`), `multi` (one or more of `options`, comma-separated in `answer:`)
or `text` (non-empty free text, up to 4000 characters); see ADR-0034. Only
`approve` questions carry `answer_yes`/`answer_no` edges; a typed question has
none and advances when answered. Option values are trimmed, unique, 1–20 in
number, at most 120 characters, and carry no commas or control characters so
the comma-separated `options:`/`answer:` line is unambiguous. Neither gate
carries a skill: a question is the engine's pause, not a session.

The four engine review actions are **Request changes**, **Restart from code**,
**Restore last good** and the held-result approval above; an open result gate's
**Approve result** is the ordinary `yes` answer to its question, not a fifth
action (ADR-0027). The engine owns an issue folder while it drives a run:
Documents refuses an edit then (one line says why), while the repository's
flow editor may save — it validates before writing, and a run that is
already driving keeps the copy it pinned when it started, so a save reaches the
next run.

Two more engine actions remedy a run without pretending it succeeded
(ADR-0033). **Skip task** (Changes task rail's overflow, with a required
reason) records `**Status:** wontfix` and `**Skipped:** <reason> · <timestamp>`
on the task file plus a `**Record:** task NN skipped: <reason>` line in
`run.md`; the skipped task is no work for per-task steps and the merge queue
(never resolved, merged or counted as landed), its dependents stay blocked, and
its branch and worktree are left for Debris/gc. A hand-written `wontfix`
without the engine's `**Skipped:**` marker is a request, not a disposition: the
run blocks with a repair naming the task. **Rerun from this step**
(Run screen's selected-step area) records
`step_windows: <step>@<row index>` in `run.md` and un-completes the step and
every enabled step downstream of it, giving those steps a fresh attempt window
while the rows, round identities and archives stay in the record; replay
honours the window across a restart. It is refused while any task has merged
if the reopened set contains a per-task step or the merge step — a step
strictly downstream of the merge (`summary`, `approve-result`, `cleanup`) is
allowed. Both actions open a confirmation naming the consequences before
dispatching, and the CLI has `skip <issue> <task> --reason TEXT` and
`rerun <issue> <step>` (see below).

`.scratch/<slug>/` is committed with the issue folder at the engine's commit
points, so its `steps/`, `sessions/`, `repairs/`, `attempts/` and `run.md` are
part of the repository's history: gate output tails, session transcripts and
repair text are included, and gate full logs live under `attempts/` as
bounded, redacted artifacts. The engine redacts recognized secrets before storing
gate output, transcripts, commands, repairs and run notes — prefixed tokens
and JWTs, private-key blocks, credential-like `token=` / `password:` / JSON
key-value pairs, URL credentials and bare `Bearer`/`Basic` tokens become
`<redacted>`. Redaction is a heuristic, not a guarantee, and existing records on
disk are never rewritten, so do not put secrets in a flow's `[env]` table or
print them from a gate; the prompt names the `[env]` keys only.

A run row's third column is a durable round identity matching the `-a<N>`
suffix under `attempts/` (a question step keeps its answer-window number), so
two edge rounds are distinguishable even though an edge leaves the attempt
budget whole. Repairs and evidence carry the durable `round` beside the window
`attempt`/`of` (a repair from an edge round also carries `round_of` and its
body names `round R of B, attempt A of M`). `run.md`'s `running:` field is
trusted only while a live engine process holds the run lock: a stale marker
left by a crash does not block Request changes, Restart from code, Restore last
good or Approve held result.

`warp-flow-cli` drives the same engine from a terminal: `new`, `run`, `status`,
`answer`, `resume`, `pause`, `abandon`, `review`, `skip`, `rerun`, `doctor`, `lint`, `gc`, flow
verbs (`validate`, `create`, `rename`, `duplicate`, `export`, `import`,
`delete`) and `--dry-run`. It is a second binary of this package, not a
separate package, and it is the way to run a flow on a machine with no window.
`new <repo> --request ... [--title T] [--slug S] [--flow id] [--effort tier]
[--source path]... [--dry-run] [--json]` uses the app's own atomic creation
layer (issue folder, spec, attachments, pinned flow) and requires a resolved
flow; `flow validate` and `flow create <repo> <toml>` reuse the collected
diagnostics and refuse to overwrite a flow. `resume` continues a record like
`run`; `abandon` records an abandoned run when no process drives it (or
signals a `warp-flow-cli` driver); `pause` sends `SIGUSR1` to a
`warp-flow-cli` driver only (the run lock's owner line names the invoked
program and pid, and the CLI installs pause/abandon handlers that set the
engine's control value at the next step boundary) and refuses to signal any
other program; a non-CLI owner must pause or abandon it itself. `review
<issue> request-changes --task N --note TEXT | restart --task N | restore
--task N | approve-held` uses the engine's review operations and prints
applied or refused truthfully. `skip <issue> <task> --reason TEXT` records the
task's skip disposition (`**Status:** wontfix` plus a `**Record:**` note);
`rerun <issue> <step>` records a new attempt window from that step and reopens
its downstream closure (ADR-0033). `--json` is available on `new`, `status`, `run`,
`resume`, `pause`, `abandon`, `review`, `skip`, `rerun`, `doctor`, `lint` and `gc`; human text is
the default. A real
`run` uses the same run-dispatch autostart as the app: it resolves
`warp-agent-cli` beside the registered `warp-agent` and starts it headlessly
when needed; `--dry-run`, `new`, `status`, `answer`, `flow validate`, `doctor`,
`lint`, `gc` and the read-only flow verbs never start a host. `doctor <issue-or-repo>` is the
read-only preflight the app's **Preflight** band shows: flow resolution,
branch, dirty tree, `.scratch` ignore rule, run lock and stale records, gate
toolchain/PATH, placeholders and collected lint findings, each with a `fix:`
line; it prints `doctor: ok` and exits 0 when nothing blocks, exits 2 on
blocking findings, and never writes. `lint <flow>` prints the same collected
diagnostics for a flow file or repository. `gc <repo-or-issue> [--dry-run]`
lists engine-owned debris (task worktrees/branches, stale `.worktrees` entries,
gate-cache leftovers) with why each item is safe or not; `--clean` or
`--item <id>` runs the confirmed cleanup and records what it removed in
`.scratch/gc-log.md`, never touching non-engine paths and never force-pushing.
The run's
attempt budget defaults to 3, is written to `run.md` as `max_attempts`, and is
read back on resume; `run --max-attempts N` sets a fresh record's budget, and a
flag that disagrees with an existing record is refused. `answer` addresses the
engine's numbered question-step files (`questions/<NN>.md`) and a harness
session's ask by its stem (`questions/ask-<step>.md`, or
`questions/ask-<step>-task-NN.md`), for example
`warp-flow-cli answer <issue> ask-analyze "Option 2: ..."`.

Not implemented today: collecting old issue folders (debris cleanup covers
recorded task worktrees/branches and caches, not whole abandoned issue
folders). PR mode ignores the local merge's conflict/gate-repair steps (`gh`
merges the PR, not the engine), and a PR-mode task's merge evidence is its
recorded PR facts rather than a `Flow-Branch` trailer. Protocol-1 door verbs
for app-only authoring and review stay out of the CLI's dependency: the CLI
drives the engine directly.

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

The step editor does not show a `max_parallel` ("Steps at once") control; edit
`max_parallel` in `workflow.toml` when a flow needs a different cap. A harness
step can set `disable_mcp = true` (or toggle **Disable MCP** in the editor):
Warp Agent then disconnects the workspace's runtime MCP servers over the door
before the step's session is created and reconnects them when the step ends.
It touches no config file, leaves other workspaces' MCP servers connected and
never creates the session if the door or harness cannot turn MCP off (ADR-0036).

`warp-flow-core`'s `flows` and `layout` modules own these paths and rules, so the
engine and the app cannot disagree about where a flow lives. A repository with
no flows gets `.flow/` when its first flow is added — by the editor's save
(reached from Repos' **Create from default menu** without Warp Agent) or by the
New flow composer's Add flow.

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
decision, indexed in [`docs/adr/README.md`](docs/adr/README.md); the family's
contract decisions stay
in [warp-suite](https://github.com/enginkirmaci/warp-suite/tree/main/docs/adr).

## License

GPL-3.0. See [LICENSE](LICENSE).
