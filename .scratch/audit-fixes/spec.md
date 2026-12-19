# Spec: Audit remediation — Warp Flow correctness hardening

**Origin:** the full-code audit of warp-flow at `5f690f2` (2026-12-19, this
session), cross-checked against `AGENTS.md`, `README.md`, `GLOSSARY.md`,
`docs/adr/0008`–`0026`, the skills, the shipped template and the scripts.
**Baseline:** `cargo test --locked -p warp-flow-core` and
`cargo test --locked -p warp-flow` are both green; the defects below are
latent or codified by tests, not failing tests.
**Plan:** [`../../tasks/plan.md`](../../tasks/plan.md)
**Tracker:** `.scratch/audit-fixes/issues/` (one local-markdown ticket per task)

## Problem

The audit found critical gaps in the workflow editor's default graph, loop
exhaustion semantics, merge integrity, artifact validation, door-failure
handling, resume safety and a handful of app views. Many contradict written
invariants in `AGENTS.md` and accepted ADRs. Some document claims describe
mechanisms that do not exist (ADR-0010 live revisions, ADR-0011 door pause,
ADR-0026 sandbox, `flow gc`, `on_exhausted` in the editor).

## Scope

The plan fixes every high and medium correctness finding that belongs in
warp-flow itself, plus the user-visible workflow/editor and tooling defects
that can be fixed without a new product decision. The issue tracker is the
local markdown tracker from warp-suite's `issue-tracker.md`.

## Decisions (approved 2026-12-19)

- **D1 — `on_exhausted = "continue"` never turns failure into success.** When
  the trigger is a failure or a rejection, exhausting the edge leaves the
  step's normal failure/rejection consequence in force; it never records a
  failed gate as `passed` or a rejected question as `done`. Success triggers
  (`gate_passed`, `verdict_ready`, `answer_yes`) are unchanged.
- **D2 — `produces` is a promise.** A harness step's declared artifact must
  exist and be readable after `Done`. A missing or blank `verdict:` on a step
  that declares a verdict edge is refused (per ADR-0016 and `review.md`).
- **D3 — the merge repair-step question follows ADR-0025.** The run blocks
  with a repair naming the open question, and the answer reaches the named
  step on the next attempt without wasting a merge attempt. (This reverses
  the current `Waiting` behaviour and its test.)
- **D4 — the default graph mirrors the shipped template's structure, with two
  deliberate differences:** every step starts disabled, and the gate commands
  are repository-agnostic (a brand-new repository may have no core crate).
  `merge` cannot name its repair steps while they are disabled, because
  validation requires a named step to be enabled.
- **D5 — the attempt budget is part of the run record.** The effective
  `max_attempts` is written to `run.md` and read on resume; a command-line
  `--max-attempts` applies only to a fresh record unless explicitly overridden.
- **D6 — accepted ADRs are amended in place** with an explicit amendment line
  in their status block, matching the repository's existing practice; the
  ADR index is updated to describe that convention.
- **D7 — fix behaviour at the one decision owner.** Engine decisions stay in
  `warp-flow-core` (tests pin them); the app renders/store-reads what the
  engine recorded. Documentation follows the code and the approved decisions.
- **D8 — an unrecognised answer blocks; it is never read as permission or as
  a rejection.** The code and test stay as they are; ADR-0023, README and the
  question UX/skills are amended to state that an approval question expects a
  yes/no word and anything else stops the run with a repair.
- **D9 — the two version writers stay for now.** `.githooks/pre-commit` still
  bumps PATCH in task worktrees and the bump gate bumps once on `main`; this
  plan changes no code for it and ADR-0019 records the actual behaviour. One
  owner remains a future decision.

## Findings mapped to tasks

| Audit finding | Task |
| --- | --- |
| Default graph writes explicit roots; omits `approve-result`; diverges from template | 01 |
| Zero-step workflow panics on "After"; add links on unparsed graph | 02 |
| `on_exhausted = "continue"` records failed gate as passed / rejected question as done; mixed-scope findings lost | 03 |
| Duplicate-trigger edges validate but only the first fires; one repair step named by two merges | 04 |
| `skill` on non-harness steps, `cwd` escape, empty harness/model/effort, reserved ids | 05 |
| Merge resolves without a merge commit when rebase drops commits; merged row before resolve; push skipped on reconciliation | 06 |
| Merge gates can leave the task worktree or main checkout unverified | 07 |
| Resolver/fixer verdict edge becomes Blocked; answered repair question burns a merge attempt; commit errors leave stale `running:` | 08 |
| Abandoned/wontfix records revived through Host, Door and CLI | 09 |
| Attempt budget not carried across resume/retry | 10 |
| `produces` unchecked; missing/blank verdict accepted; `latest_repair` lexicographic | 11 |
| Malformed session ask files ignored; question ordering and per-task matching; prompt names raw `produces` | 12 |
| Transport errors treated as a session's `blocked`; stale `running:` on errors | 13 |
| Door unavailable blocks instead of pausing and burns the attempt budget | 14 |
| Failed session not interrupted/recorded; pre-prompt events can finish a turn; `subscribe-overflow` ignored | 15 |
| Configured subfolder repository writes `.scratch`/`.flow` in the subfolder | 16 |
| Answered harness question stays "Waiting on you" in the store | 17 |
| Answer draft leaks across runs/questions | 18 |
| Pausing a waiting run is hidden; the answer footer lies | 19 |
| Workflow save can reuse a revision or overwrite an external edit | 20 |
| Task & diff gate list and Artifacts workflow tab read the template instead of the run's graph | 21 |
| Artifacts editable while another process drives the run | 22 |
| `version.py check` ignores path-dependency manifests | 23 |
| `bump.py` post-commit failure and hardcoded interpreter | 24 |
| `on_exhausted` cannot be authored in the editor | 25 |
| Unrecognised answer drift between ADR-0023 and the code | 26 (ADR), 29 (question UX/skills) |
| ADR/README/GLOSSARY/skill claims and stale strings | 26, 27, 28, 29, 30 |

## Out of scope / deferred

- **ADR-0026 session write boundary** (sandbox/staging architecture): needs
  warp-agent and dsh changes and its own cross-repo plan. Track as a security
  follow-up; no code change here.
- **ADR-0010 live workflow revisions** (reload at each step boundary, author/
  timestamp/reason metadata): needs a design decision; the plan records the
  actual pinned-at-start behaviour in the ADR instead of building it now.
- **`pr` merge mode, `flow gc`, `select`/`multi`/`text` question kinds,
  `on_exhausted` on steps beyond editing**: features, not audit repairs.
- **Two version writers (`.githooks/pre-commit` and the bump gate) and the
  dirty-bump retry policy**: the two-writer behaviour is documented (D8); a
  code change and the retry policy stay future decisions.
- **Non-UTF-8/escaped paths in `conflicted_files`/`diff`**, **lock bypass via
  linked worktrees**, **resume with an edited pinned workflow**, **pane
  navigation on non-Run tabs**, **nested-repository guard asymmetry**,
  **repeated UI-thread I/O**, **pasted image MIME sniffing**, **`wontfix`
  pill label**, **`ping` `version` field debate**: low/medium risks deferred
  to a follow-up unless they block a task above.

## Resolved at plan approval (2026-12-19)

1. **Unrecognised answer:** blocking is retained; no code change. ADR-0023 and
   the question UX/skills are amended to say a yes/no question stops on an
   answer it does not recognise (D8).
2. **ADR-0010:** accept pinned-at-start and amend the ADR; live reload plus
   author/reason revision metadata stays future.
3. **Two version writers:** keep the current behaviour, change no code, and
   record it in ADR-0019 (D9).
4. **Merge repair-step question status:** D3 confirmed (block with a repair
   per ADR-0025).
5. **Default graph gate commands:** D4 confirmed (generic commands; merge
   names no disabled repair steps).
6. **`flow gc`/`pr`/question kinds:** documented as future/not implemented;
   not built in this effort.
7. **ADR amendment convention:** D6 confirmed (amend accepted ADRs in place
   and update the ADR index).

The tracker tickets were flipped from `needs-triage` to `ready-for-agent` on
this approval.
