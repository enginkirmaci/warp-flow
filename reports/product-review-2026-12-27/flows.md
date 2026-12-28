# Flow authoring and run lifecycle — product review

Date: 2026-12-27. Base: HEAD `bbea3f4` (v0.1.245); historical review snapshot of that tree. Scope: flow authoring, New run, run
lifecycle, review desk, cleanup, concurrency, CLI parity, agent isolation.
Method: static reading only; the app was not launched, nothing was modified.
"Verified" follows the cited code; *derived* marks UI consequences. Engine
findings EN-01…EN-07 are in `engine.md`; cross-references avoid double-counting.

## 1. Top themes (ranked)

1. **The first-run on-ramp is an AI-only maze.** A flowless repo can be added and
   given a run, but not a flow without Warp Agent; the manual default-menu editor
   is unreachable from Repos; the New run page invites an unpinned run guaranteed
   to fail at Start (FL-01/02). Off-`main` checkouts fail even later (FL-03 / EN-03).
2. **Authoring edits change more than the screen says.** Saving a flow dirties the
   checkout and blocks Start/Resume in that repo (FL-04); removing a step rewires
   dependents into roots (FL-05); adding/removing harness steps breaks per-flow
   isolation (FL-06); `REPLACE:` drafts pass (FL-08).
3. **Run state is not always honest, and running is opaque.** Held results still
   offer Resume and count the gate done (FL-07); running sessions show no elapsed
   time or activity (FL-10); the one-run-per-repo limit is invisible until Start
   (FL-15).
4. **Remediation narrows when the run needs it most.** After the first merge the
   review desk's task actions close, and no-edge flows get advice about an
   immutable pin (FL-09); no per-task skip (FL-12); no GC for debris (FL-13).
5. **Flow lifecycle management is missing.** No rename/delete/duplicate, raw TOML,
   `[env]`/`repo_map`, revision restore, or in-app broken-file repair; draft names
   are fixed (FL-11, FL-17).
6. **Headless parity stops at "run an existing issue".** Create, author, lifecycle
   and review actions are app-only (FL-14).

## 2. Findings

**FL-01 · P1 · The first flow of a repository can only be drafted by Warp Agent.**
A no-flow repo auto-opens only the compose card (`src/ui/repo_flows.rs:274-277`),
which requires a description plus **Generate with Warp Agent**
(`src/ui/flow_compose.rs:968-999`) and only offers **Add flow** for a validated
draft (`flow_compose.rs:1054-1067`). The editable shipped menu still exists
(`src/ui/screens/workflow.rs:684-746`, `helpers.rs:363-517`), but the window routes
to it only from a flow card (`src/ui/window.rs:2248-2273`) or a run rail's
**Template**, which sets no route when nothing matches and falls back to the
default (`window.rs:1665-1707`). README's "A repository with no template opens on
the default menu" (README.md:339-357) is false on the Repos path.
**Why:** declaring a static graph must not require AI, the headless runtime, or
a detour through a run. **Fix:** expose "Create from default menu" (and
blank/duplicate) in Repos, allow the editor for an empty repo, correct the README.

**FL-02 · P1 · New run allows a flowless or ambiguous unpinned run that fails at Start.**
The page states "No flows in this repository. The run is created unpinned; Start
resolves the repository default." (`src/ui/new_run.rs:56-58,672-680`); Create is
gated only on repo + request/sources (`new_run.rs:1262-1272`), so the issue has
no pin (`run_create.rs:482-489`). Start then fails: "the repository has no flow
files… add a flow first" (`prepare.rs:222-232`, `flows.rs:345-348`). With
multiple named flows and no legacy default, the note invites "or leave the run
unpinned" (`run_create.rs:618-627`) while an unpinned Start is refused as
ambiguous (`flows.rs:354-359`). **Why:** a successful-looking Create becomes a
failed Start with no link to the fix. **Fix:** require a resolved flow at Create
with a link to flow creation, or guide the resolution; remove the unpinned
invitation where no default exists.

**FL-03 · P1 · New run asserts "Base branch: main" without checking the checkout.**
The page always prints the constant `BASE_BRANCH = "main"`
(`src/ui/new_run.rs:1590-1595`, `crates/warp-flow-core/src/diff.rs:44`); no
main/off-main preflight exists (only the dirty check, `run/state.rs:593-595`);
`commit_issue` silently skips off `main` (`run/merge.rs:635-638`) and the merge
refuses `NotOnMain` only later (`merge.rs:167-171`; engine **EN-03**).
**Why:** on `master`/`develop` or a feature branch, sessions and gates are spent
on the wrong base and the first merge blocks. **Fix:** engine preflight plus UI
truth: show the actual branch/base or refuse before Create.

**FL-04 · P1 · Saving a flow silently blocks Start/Resume of runs in that repository.**
Save writes `.flow/*` (never committed by the app) and warns only about the merge
(`src/ui/screens/workflow.rs:1478-1487`), while `Runner::build` enforces a clean
tree on **start and resume** (`crates/warp-flow-core/src/run/state.rs:592-595`),
refusing any dirty path outside `.scratch/` (`prepare.rs:450-474`). New run has
no dirty indicator (grep: no `dirty`/`uncommitted` in `src/ui/new_run.rs`).
**Why:** editing a flow while a run is paused/blocked/waiting/held makes that run
unresumable until git commits; Start after any uncommitted repo work fails the
same way. **Fix:** name the affected live runs when a save would block them, show
dirty state on New run, and make the Start/Resume failure explain the commit.

**FL-05 · P1 · Removing a step silently turns explicit dependents into roots.**
`remove_step` deletes the step then strips it from every `depends_on`
(`src/ui/screens/workflow.rs:1298-1334`); `Some([])` means "waits for nothing"
(`graph.rs:1253-1270`). Disabled steps inherit dependencies, removal does not;
there is no confirm/undo (`render.rs:369-378`). **Why:** removing `test` makes
`review` a root that may run before `code`; the graph still validates, so Save
succeeds and the next run behaves differently. **Fix:** rewire dependents to the
removed step's resolved dependencies (or refuse while named), confirm the new
edges, and add last-saved restore.

**FL-06 · P1 · Graph edits bypass or break a flow's agent-isolation policy.**
The policy's `steps` is set at Add/first Save or by Edit with Agent
(`isolation.rs:406-432`). `add_step` creates a harness step with `agent: None`
(`workflow.rs:1233-1297`); `Policy::validate` does not require every harness step
to be assigned (`isolation.rs:180-224`), so Save passes and the new step runs as
the harness default (full capabilities, no fallback band). Removing or re-kinding
a policy-assigned step makes Save fail ("the flow and its agent policy
disagree"), and there is no manual policy editor — only Install/Decline/Add/
Remove isolation and **Edit with Agent** (`src/ui/screens/workflow/fields.rs:455-635`).
Picking the flow's agent manually on a new step also fails Save. **Why:** a
normal graph edit silently widens the security boundary or makes the flow
unsavable. **Fix:** own the policy with the flow — auto-extend/shrink `steps` on
graph edits (with warning), expose skills/capabilities in the inspector, and
warn before Save when any step would run outside the flow agent.

**FL-07 · P1 · A held result still offers Resume, and its gate counts as done.**
The engine records the row `held` (`crates/warp-flow-core/src/run/steps.rs:1410-1427`);
the store maps it to `Idle` (`src/store/views.rs:315-328`) then "question with no
open question" to `Done` (`views.rs:196-206`), so the rail counts it. `actions::
plan_with` has no held case (`src/ui/actions.rs:192-214`): blocked, `failed_step`
is `None`, so Resume; the ⋯ menu renders "Resume run" (`src/ui/run.rs:1631-1641,1775-1785`).
README says the held state's one verb is **Approve result** (README.md:173-175,
442-448); the held card shows it, the menu still offers a no-op Resume.
**Why:** the UI says the gate is done while blocked, and invites a loop.
**Fix:** held-aware plan (Approve result, no Resume), a distinct held state, and
exclude held from done counts.

**FL-08 · P2 · `REPLACE:` gate placeholders pass every validation gate.**
`Workflow::validate` checks only non-empty commands (`graph.rs:1038-1050`);
`prepare` checks nothing; only the author prompt forbids them
(`author.rs:564-566,733-739`) and the guide states the rule
(docs/flow-example/GUIDE.md:80-81). The composer's last check validates graph,
id and artifact (`src/ui/flow_compose.rs:2480-2512`), not commands; the draft
card shows chips/counts, not commands (`flow_compose.rs:2277-2360`).
**Why:** a draft can be added with gates that all fail `sh -c "REPLACE: …"`,
burning attempts and blocking the run. **Fix:** refuse `REPLACE:` in Add/Save/
enable, list unfilled gates in the draft, and preflight before Start.

**FL-09 · P2 · Review actions go run-wide read-only after the first merge, with unfollowable advice.**
`merge_refusal` refuses Request changes/Restart/Restore once any task is resolved,
any `merged` row exists, or a merge started/is in flight (`review.rs:442-500`);
all three plans consult it (`review.rs:637-720,791-905`). For a pinned flow with no
review step/edge the refusal says "add… to the pinned workflow" (`review.rs:679-703`)
— an immutable artifact mid-run. **Why:** after task 1 lands, the person cannot
send back unmerged task 2; the no-edge message sends them to the wrong file.
**Fix:** explain the post-merge limit before the click; say the pinned flow lacks
an edge and needs a new run; consider an ADR question on reviewing an unmerged
task while no merge for it is in flight.

**FL-10 · P2 · No live session activity or elapsed time while a run works.**
Session records (with transcript) are written only after the worker reports
(`crates/warp-flow-core/src/session.rs:1-13`); door events are consumed inside
`DoorHarness` and never reach the UI (`door.rs:1362-1531`); durations come only
from recorded evidence (`src/ui/run_rail.rs:593-603`, `src/ui/run.rs:2434-2452`)
and a running step has no start clock (harness silence window 900 s, AGENTS.md).
**Why:** a long session is indistinguishable from a hang, and the person cannot
open it in Warp Agent from Flow. **Fix:** record session start/id at dispatch,
show elapsed time and a read-only status/link from existing door pushes.

**FL-11 · P2 · Flow lifecycle and recovery operations are missing.**
No delete/rename/duplicate/raw-TOML editor exists (grep across `repo_flows.rs`,
`flow_compose.rs`, `screens/workflow*`; only `create_flow` in `flows.rs:609`).
A parse error locks the editor: "fix it outside Warp Flow" (`workflow.rs:713-727`).
`[env]`/`repo_map` have no form fields — only `max_parallel` (`fields.rs:118-150`).
Revisions are display-only (`render.rs:1002-1075`), so undo is git. Draft names
are Agent-chosen; a collision requires Discard + regenerate
(`flow_compose.rs:2277-2360`). **Why:** team flow upkeep needs a terminal.
**Fix:** rename/delete/duplicate with policy handling, editable draft name,
validated raw-TOML mode, env/repo_map rows, revision diff/restore.

**FL-12 · P2 · No per-task skip/cancel; only whole-run Abandon.**
Action surface is Start/Resume/Retry, Pause, Abandon plus four review verbs
(`src/ui/actions.rs:19-30`, `src/host.rs:446-560,650-760`); no skip exists
(grep "skip" finds only `StepState`). **Why:** one impossible task strands the
rest and skips cleanup. **Fix:** an engine-owned, recorded task disposition
(e.g. `wontfix` with reason) that removes it from readiness/merges, keeps the
merge barrier and never reads as success.

**FL-13 · P2 · No `flow gc` or debris view; abandoned/held runs leave worktrees and branches.**
Cleanup runs only as a flow step after `approve-result` (ADR-0021; GLOSSARY:33);
`flow gc` is explicitly absent (README.md:484-488). Abandon records status
without cleanup (`src/host.rs:512-555`); held results keep everything on purpose.
The head shows only the first task's branch + `+N` (SPEC-run-workspace); no list
or removal action. **Why:** debris accumulates with no product path to inspect
or remove it. **Fix:** reuse cleanup for `flow gc`/per-run "Clean up merged
debris" (dry-run, list, confirm, run-recorded branches only) plus a debris list.

**FL-14 · P2 · Headless CLI parity: can run an existing issue, cannot create or manage it.**
`warp-flow-cli` has only `run`, `status`, `answer`
(`src/bin/warp-flow-cli.rs:6-19,73-77`); `run` needs an existing issue with
`spec.md`; `answer` writes the question and asks for a re-run (`src/bin/warp-flow-cli.rs:256-271`).
Authoring, validation, New run, pause/resume/abandon, review verbs and JSON status
are app/host-only (README.md:470-488); the protocol-1 door also lacks
create/start/review verbs. **Why:** CI cannot build a run from a request or files.
**Fix:** add `new`, flow verbs, lifecycle and review verbs, `--json`; keep
read-only paths passive.

**FL-15 · P2 · "One run per repository" is enforced but invisible in the action plan.**
`Host::begin` refuses any start/resume while another run in the repo drives
(`src/host.rs:904-914`). `actions::plan_with` has no repo-busy input; its
`elsewhere` check applies only to a record that already says `running`
(`actions.rs:257-279`). So Ready run B in a busy repo shows **Start run** and the
refusal arrives after the click (`run.rs:198-204`). **Why:** the board implies
parallelism the engine does not allow. **Fix:** pass active-per-repo state into
the plan; show "waiting for run A" with disabled Start and a reason.

**FL-16 · P2 · Template silently opens the repository default when the run's flow is gone.**
`template_flow_route` returns the matching flow or `None` (`window.rs:1675-1707`);
`open_run_template` then lands in `show_repo` → default flow
(`screens/workflow.rs:488-500`), with no notice that the edited flow differs from
the run's pin. **Why:** the person thinks they are editing their run's flow.
**Fix:** banner + read-only context naming the missing flow and the default shown.

**FL-17 · P2 · New run has no title or slug field.**
The form has repo/flow/request/sources/effort; the title is the first non-empty
request line (or first source's title) cut at 72 characters and the slug is
derived and uniquified (`src/run_create.rs`); only `.scratch/<slug>` is previewed
(`new_run.rs:2019`). **Why:** a pasted log becomes the board identity and the
slug cannot be chosen; renaming means editing `spec.md` and still keeping the old
folder name. **Fix:** optional title/slug fields seeded from the derived values.

**FL-18 · P2 · Attempt budget is CLI-only.**
`--max-attempts` exists only in the CLI (`src/bin/warp-flow-cli.rs:32,103,199-216`); no UI control
or display exists (grep `max_attempts` in `src/ui` is empty); Retry opens a fresh
window with the same budget. **Why:** a person cannot express a larger budget or
see it before `run.md` appears. **Fix:** show the budget in the Run tab/Run
Setting and allow changing it before Start via an engine-owned action.

## 3. Journey friction map

| Journey | Where it hurts | Fix |
| --- | --- | --- |
| Add repo → first flow | Only the Agent composer; manual menu hidden; README wrong (FL-01). | Manual/blank/duplicate entry. |
| Agent draft → Add | Name uneditable; `REPLACE:` hidden; commands visible only after Add (FL-08/11). | Name field, gate preview/refusal. |
| Authoring graph | Removal rewires dependencies; isolation blocks Save; dirty save breaks live runs; broken TOML locks editor; no undo (FL-04/05/06/11). | Rewire+confirm, policy-aware edits, preflight, restore. |
| Agent isolation | Graph edits drift from policy; skills/caps only via AI; new machine falls back with a post-hoc band. | Policy inspector, auto-extend, pre-session warning. |
| New run | Good sources/preview/effort/create; no flow allowed, false base, dirty unseen, no title/slug (FL-02/03/04/17). | Preflight, honest facts, name fields. |
| Question / plan / held | Good plan/reject prompts; held menu offers Resume; no live activity (FL-07/10). | Held-aware plan, elapsed/session status. |
| Blocked / retry | Good repair text/Explain; fixed budget, no skip, off-main fails at merge (FL-12/18/03). | Editable budget, skip, preflight. |
| Review desk | Good eligibility/confirm; task actions close at first merge; no-edge advice impossible (FL-09). | State-aware guidance, corrected copy. |
| Merge → summary → cleanup | Ordering/determinism correct; abandoned/held debris unmanaged; `pr` absent (FL-13). | GC/debris viewer. |
| Concurrency / CLI | Pin protects edits; repo-busy invisible; Template fallback; CLI can't create (FL-14/15/16). | Busy state, Template banner, CLI verbs. |

## 4. Candidate initiatives

| # | Initiative | Effort | Risk | Dependencies | Shape |
| --- | --- | --- | --- | --- | --- |
| I1 | **First-flow on-ramp** — manual/blank/duplicate in Repos, editor for empty repos, draft name, README fix. | S/M | Low | none | Quick win |
| I2 | **Run-readiness preflight** — read-only check (flow resolves, `main`/current branch, clean tree, repo busy, no `REPLACE:`, lock) shown at New run and before Start/Resume, with fix links; shares EN-03 engine work. | M | Low–Med | I1 links; EN-03/doctor | Quick win → structural |
| I3 | **Safe graph edits** — remove inherit/refuse + confirm, undo/last-saved, live validation, `[env]`/`repo_map` rows. | M | Medium | revert API in flow-store | Structural |
| I4 | **Flow lifecycle** — rename/delete/duplicate with policy handling, raw-TOML repair, revision diff/restore, broken-file editing. | M/L | Medium | I3; policy ownership | Structural bet |
| I5 | **Isolation coherence** — policy fields in inspector, auto-extend/shrink on graph edits, preflight fallback warning, reconsider `["*"]` default. | M | Med–High | I3/I4; policy ADR | Structural/security |
| I6 | **Honest state + live progress** — held-aware plan/state, elapsed + session link from read-only events, repo-busy in plan, budget control, run timeline. | M | Low–Med | engine observability pack | Quick wins + structural |
| I7 | **Remediation completeness** — per-task skip ADR, post-merge guidance, `flow gc`/debris viewer. | M/L | Medium | engine gc/doctor; ADR | Structural |
| I8 | **Headless parity** — CLI `new`, flow verbs, pause/resume/abandon, review verbs, `--json`; door only where needed. | M/L | Medium | I2/I6/I7 host APIs | Structural bet |

**Quick wins:** held plan/menu and held state (FL-07); show `max_attempts`
(FL-18); save warning naming live runs (FL-04); fix immutable-pin wording
(FL-09); refuse `REPLACE:` (FL-08); show real base branch (FL-03); fix literal
multi-space strings in `workflow.rs:1478,1483,1621`; README correction.

**Guardrails:** no engine model calls; preflight reads only; held approval is the
only exit; authoring writes only on explicit save; policy changes save with the
flow and fail closed; skip/cleanup are engine-owned durable verbs; live progress
is read-only; runs keep their pinned graph.

## 5. Preserve

- Drafts never touch the target before Add; previews read-only; isolation session
  separate from drafting; Add is create-if-absent.
- Read-downwards dependencies + disabled-step inheritance; acyclic graphs; edge
  triggers/budgets/exhaustion; validation; pinned runs immune to edits; append-only
  revisions with stale-write refusal.
- Single scheduler writer; artifacts/exit codes decide; questions/repairs as files;
  plan rejection loop; yes/no vocabulary; held blocks cleanup; approve → cleanup
  order; deterministic summary; merge barrier; dirty rule; issue commits only on
  main; recorded branches; per-attempt evidence.
- Engine-owned review eligibility/refusals; one shared confirmation with real
  scope; no optimistic UI; no un-merging.
- Isolation fail-closed dispatch, durable fallback band, explicit orphan removal,
  no writes on passive paths.
- Question card copy/keyboard access; triage dirty-draft guard; Documents
  ownership; source previews; Run Setting preview; held card; read-only Explain.

## 6. Unverified

- Held menu/rail rendering (FL-07) and the removal/rewire and isolation
  consequences (FL-05/06) are code-derived; the live pass should confirm.
- Real Agent drafts (frequency of `REPLACE:`, missing review edges), Warp Agent
  autostart/door behavior, real harness sessions and the 900 s window, CLI exit
  behavior, and machine installs were not exercised.
- Whether FL-01's hidden manual path (Run rail → Workflow → Template) is an
  intentional fallback is unknown; routes were traced, not intent.
- FL-02's ambiguous-default case needs multiple named flows without `workflow.toml`
  (removal by hand); the no-flows case is common.
- FL-09's disabled-state wording was not read in full; engine reasons and spec
  intent are verified, the exact visible moment is not.
