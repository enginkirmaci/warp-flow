# Run Effort Setting

## Problem Statement

How might a developer starting a run on the New run page lower or raise the
thinking effort of the whole run from one control — without editing the
repository's flow — and see, before Create, exactly which effort every harness
step will run at?

Today the flow owns every step's effort: `.flow/workflow.toml` says
`analyze = high`, `code = low`, `review = high`, and the rest. To spend less
(or more) on one run, a person edits the flow file, creates the run, and edits
it back. New run already picks which flow the run pins; Create resolves that
flow and writes the graph to `.scratch/<slug>/workflow.toml`, so the run has a
durable place for per-run step settings. Nothing on the page exposes effort.

Target user: the developer who knows the flow and wants to trade quality against
cost and time for this one run.

Success: a **Run Setting** section on New run with one **Max effort** control;
moving it one tier moves every enabled harness step with an explicit effort one
tier in its own model's ladder; the collapsible **Breakdown** shows each such
step's flow effort and run effort before Create; Create pins exactly what the
Breakdown showed; the repository flow is untouched; and an untouched control
pins the same graph as today.

## Recommended Direction

**A run-level effort shift anchored on the flow's own maximum, previewed inline
and written into the pinned graph.**

### The shift rule

One pure resolver owns the whole computation; the panel and Create both call it.

- **Ladder.** Every model's catalog entry lists its effort variants in ascending
  effort order (the door's order). Each harness step with an explicit effort
  sits at a position in its model's ladder.
- **Flow ladder.** The run may use several models. Merge their ladders into one
  tier order: a tier that appears in more than one model is one step, and each
  model's own list must agree with the merged order. If the lists cannot be
  ordered consistently (for example two models with disjoint, unrelated tier
  names), the control is disabled with a message naming the models; it never
  guesses a ladder.
- **Flow default.** The starting value is the flow's own highest explicit
  effort among the run's enabled harness steps, located on the flow ladder.
  This is the "maximum" the person starts from. Disabled steps and steps
  without an effort do not set it. If no enabled harness step has an explicit
  effort, there is nothing to adjust and the control is disabled.
- **Moving the control.** The picker offers every tier on the flow ladder, so
  the person can go below or above the flow default. A move of N tiers sets
  `delta = ±N` relative to the flow default; every enabled harness step with an
  explicit effort moves N positions in its own model's ladder, clamped to that
  ladder's first and last variant. Up and down follow the same rule: raising
  the maximum raises every step N tiers and clamps at the top.
- **Gaps and ends.** The count runs on each step's own ladder:
  `effective = clamp(declared + delta, 0, ladder.len() - 1)`. When a model's
  ladder lacks tiers the flow ladder has (no `medium`, for example), the step
  still moves `delta` positions and lands on its nearest existing tier in the
  direction of the move; the Breakdown marks that row. A step at its ladder's
  floor or ceiling is marked "at lowest" or "at highest" rather than silently
  stopping.
- **Unset stays unset.** A step with no effort runs the model's own default,
  which the door does not publish; the Breakdown shows "Model default" in both
  effort columns and never shifts or invents one.
- **Unknowns stay warnings.** A step whose model is missing from the catalog,
  or whose declared effort is not in its ladder, is left unchanged and flagged;
  the resolver does not substitute a value.

Example, ladder `low < high < max`, flow `analyze = max`, `review = high`,
`code = low`:

| Step | Flow | Max effort = High (one tier down) | Max effort = Max (flow default) |
|---|---|---|---|
| analyze | max | high | max |
| review | high | low (no medium on this ladder) | high |
| code | low | low — at lowest | low |

The High column is what the Breakdown shows before Create and what the pinned
workflow carries after Create.

### UI on New run

- Add a **Run Setting** section to the left column, after **Flow** and before
  **Request** — the flow determines everything the section previews.
- **Max effort** is a kit picker (the same pattern as Flow) listing the tiers
  of the flow ladder. The flow's own maximum is marked **Flow default**. A
  one-line summary beneath says what the choice does: for example
  "1 tier below flow max · 3 of 5 harness steps shift" or "No step effort
  changes". Helper copy states the rule in one sentence: *moving this shifts
  every harness step by the same number of levels in its own model's ladder.*
- **Breakdown** is a disclosure inside the section, closed by default. It lists
  every **enabled harness step** in pipeline order: step id (with a per-task
  badge), model, **Flow** effort, **Run** effort, and the note when a step is
  clamped or lands on a neighbouring tier. Unset efforts read "Model default".
  The panel is read-only: editing one step's effort stays in the flow editor.
  A footnote names what is not listed (gates, human steps, merge, summary and
  disabled harness steps) with their counts.
- **Empty and disabled states** are honest: no resolved flow (an unpinned run)
  says "Choose a flow to set its effort"; a flow with no explicit effort says
  "This flow leaves every effort to the model default"; a missing model or an
  unmergeable ladder says which model or models caused it. The catalog read is
  the cached, passive one the workflow editor already uses; the section never
  starts the harness.
- Changing Repository or Flow resets the control to the new flow's default and
  closes the Breakdown; the stored state always belongs to the flow on screen.
- Accessibility: the disclosure is a button exposing its expanded state, the
  picker has an accessible name ("Run max effort"), and the shift, clamp and
  gap notes are text, not colour alone.

### What Create writes

- Create resolves the selected flow exactly as it does today, passes the
  resolved graph and the chosen tier through the same resolver, and pins the
  shifted graph to `.scratch/<slug>/workflow.toml`. No new file, no new
  `run.md` field, no database: the pin already carries each step's effort and
  is what preparation reads.
- The repository's `.flow/` files are never written. A second run can choose a
  different maximum.
- With the control untouched at Flow default, the pin is the same graph as
  today. A changed control writes only enabled harness steps' efforts; every
  other field and step in the graph is unchanged.
- The choice lives only in the form: it is not remembered, and it cannot be
  changed after Create. To change the effort of an existing run, edit its
  pinned flow or create a new run.
- The preview resolves the same graph Create pins. If the repository flow
  changes on disk while the page is open, the next preview and Create recompute
  from the fresh graph; if the chosen tier is no longer on the flow ladder,
  Create pins the fresh flow unchanged rather than a stale tier.

### Why this over the alternatives

- **Cap only** would drop steps above the chosen maximum and leave lower ones
  alone. It is simpler and preserves the flow author's spread differently, but
  it is not what this idea asks: lowering the maximum here lowers the `high`
  step too.
- **One effort for the whole run** is the simplest mental model but destroys
  the flow's deliberate differences (`code = low`, `review = high`), and the
  flow editor already exists for a run that wants one flat effort.
- **Per-model selectors** would be more precise for mixed-model flows, but
  turn one decision into several; the merged ladder with flagged nearest tiers
  keeps one control.

## Key Assumptions to Validate

- [ ] **Dealbreaker — the catalog order is the effort ladder.** The door
  publishes each model's variants in ascending effort order, and New run can
  read the cached catalog without starting the harness. The sibling adapters
  sort with `variant_rank` before publishing; confirm the real door's answer
  for both harnesses flows use. Test: with the real catalog, a one-tier move
  on `low/high/max` and `low/medium/high/max` lands where the rule says; a
  model missing `medium` lands on its neighbouring tier.
- [ ] **Dealbreaker — the shifted graph is what the run executes.** Changing a
  step's effort on the resolved `Workflow` before pinning produces a valid pin
  and preparation runs exactly the pinned effort. Test: create a run with a
  shift; assert the pin's step efforts; assert `.flow/` is untouched; run a
  stub harness door and observe the chosen effort.
- [ ] **Dealbreaker — real multi-model flows have a mergeable ladder.** The
  ordered variant lists of the models used in the repositories merge into one
  consistent order; if they do not, the control must decline with a clear
  message. Test with the models in warp-flow and warp-notes plus one synthetic
  disjoint pair.
- [ ] **Important — untouched is byte-identical.** With the selector at Flow
  default, the pinned workflow matches today's pin. Test: create the same run
  before and after the change and compare the pinned bytes.
- [ ] **Important — preview equals pin.** The Breakdown's Run column and the
  pinned workflow come from one resolver and agree for every step. Test:
  resolve a plan, create the run, compare each step.
- [ ] **Important — unset and disabled steps do not distort the baseline.**
  Only enabled harness steps with explicit efforts set the flow default and
  shift; unset stays "Model default"; a flow with no explicit efforts has no
  control. Test each case.
- [ ] **Important — clamps and gaps are visible.** The Breakdown marks floor,
  ceiling and nearest-tier landings instead of changing a step quietly. Test
  each end and a missing tier.
- [ ] **Stale catalog is accepted as today.** A cached variant the harness no
  longer publishes blocks at dispatch with the existing named repair; the
  setting never substitutes. Test that New run uses the same cached-catalog
  policy as the workflow editor and refreshes passively on open.

## MVP Scope

1. Pure resolver: input is the resolved workflow, the cached catalog and the
   chosen tier (or none); output is the flow ladder, the default tier, the
   per-step rows and the shifted workflow. Unit tests cover up, down, both
   clamps, gaps, unset efforts, no explicit efforts, missing model, unmergeable
   ladders and zero delta.
2. New run state: the chosen tier for the current flow, reset on repository or
   flow change, Breakdown open/closed; no persistence beyond the form.
3. Run Setting section and inline Breakdown on New run, after Flow; honest
   disabled and empty states; accessible disclosure and picker.
4. Create applies the resolver before writing the pin; the default path and the
   atomic cleanup are unchanged.
5. Page probes: section and disabled states, picker default and summary,
   Breakdown rows and clamp notes, Create writes the shifted pin while `.flow/`
   is untouched, and an unpinned run keeps the section disabled.
6. Docs after implementation: README and the New run spec state the setting
   and the pin contract; this idea is the input for that spec.

## Not Doing (and Why)

- **Cap-only mode** — this idea moves the whole ladder; a cap would leave lower
  steps alone and break the rule the person chose. One behaviour, shown
  clearly in the Breakdown.
- **Per-step overrides in the Breakdown** — the flow editor owns single-step
  editing; a read-only Breakdown keeps Run Setting one decision.
- **Remembering the choice or a repository default** — this is a per-run
  decision; a stored default would silently change later runs.
- **Editing after Create** — the pin is the run's durable record; a change
  means editing the pinned flow or creating a new run.
- **Changing models, harnesses, agents or subagent effort** — only step-level
  `effort` on enabled harness steps moves; the rest of the graph is untouched.
- **Cost or time estimates** — there is no reliable per-tier cost or duration
  data; the Breakdown shows exact efforts, never a projected bill.
- **Starting a harness or refreshing a live catalog from this control** — the
  passive cached read is the contract; no host is started for a form.
- **A modal or separate screen** — the inline disclosure inside Run Setting is
  the chosen shape.
- **Schema or `run.md` changes** — the pin already records every step's effort;
  no new field is needed.

## Open Questions

- What ladders do the real flows in warp-flow and warp-notes carry today? If a
  model has a tier outside the others, capture it as a test fixture before the
  spec.
- Should the Breakdown show disabled harness steps dimmed, so the full pipeline
  reads at a glance? Recommendation: footnote first, revisit after use.
- Should non-harness steps appear as rows with "no effort" instead of only in
  the footnote? Recommendation: no; they do not run at an effort.
- Should New run passively refresh the catalog when it opens with an empty
  cache? Recommendation: yes, the same passive read the editor uses, never a
  host start.
- Should the pin or `run.md` record the chosen maximum for audit beyond the
  resulting efforts? Recommendation: no; the pin's per-step efforts are the
  record.

## Builds on

- `src/run_create.rs` — `create_issue_with_sources_and_flow` resolves the flow
  and writes the pin.
- `src/ui/new_run.rs` — the New run form and its left column.
- `src/store.rs` — the cached catalog (`Settings::catalog`).
- `src/ui/screens/workflow.rs` — the passive catalog read the editor uses.
- `crates/warp-flow-core/src/door.rs` — `read_catalog`, variants in door order.
- `.flow/workflow.toml` — this repository's real step efforts.
