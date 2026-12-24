# UI language and state system — task list

Plan: [`plan.md`](plan.md) · Spec: [`../spec/SPEC-ui-language.md`](../spec/SPEC-ui-language.md)
· Map: [`../spec/capability-map-ui-language.md`](../spec/capability-map-ui-language.md)
· Decisions: [`../reports/ui-audit/findings/03-decisions.md`](../reports/ui-audit/findings/03-decisions.md)
· Audit: [`../reports/ui-audit/00-synthesis.md`](../reports/ui-audit/00-synthesis.md)

Approved 2026-12-24: S1 worded attention entry · S2 need_you = Waiting + Blocked ·
S3 Repos landing · S4 composer says what Generate does · S5 one flow-editor head ·
S6 Settings filter (search probe inverted in the same change).

## Phase 1 — Foundations

- [ ] 01 — Task diff on its true base (`engine-task-diff`)
- [ ] 02 — Copy module and term table (`copy-and-vocabulary`)
- [ ] 03 — One scope count (`scope-counts`)

### Checkpoint A — Foundations
- [ ] Both test packages, app+core clippy, both fmt checks pass
- [ ] `copy_probe` and `counts_probe` green; zero-state sentence wording unchanged

## Phase 2 — Shell, Settings, composer, editor

- [ ] 04 — Worded attention entry and one hue (S1, S2)
- [ ] 05 — Settings filter and search probe (S6)
- [ ] 06 — Composer says what Generate does (S4)
- [ ] 07 — One flow-editor head, one vocabulary (S5)

### Checkpoint B — Shell decisions
- [ ] `status_probe`, `search_probe`, `settings_probe`, `flow_compose_probe`,
  `workflow_probe`, `flow_detail_probe` green; suites, clippy, fmt pass
- [ ] Manual 1500×960 and 1180 px check: worded bar entry, Settings filter, composer copy,
  single editor head

## Phase 3 — Runs board and scope

- [ ] 08 — Scope chips vs run filter (D3)
- [ ] 09 — Board layout: one grid, visible lanes (D4, D6)
- [ ] 10 — Scope is a history step; empty states say the cause (D5)
- [ ] 11 — Board copy and remembered sort

### Checkpoint C — Runs board
- [ ] `repo_refresh_probe`, `list_layout_probe`, `board_probe`, `history_probe` green;
  suites, clippy, fmt pass
- [ ] 1500/1180 px: scope and filter visibly different; off-screen lane discoverable;
  scope Back returns to All Repos

## Phase 4 — Run head, gates, steps

- [ ] 12 — The run's title has a schema (D7)
- [ ] 13 — Every run state has its action on first paint (D9, D10)
- [ ] 14 — The gate names its evidence and its sides (D8, D11, D12, D13)
- [ ] 15 — Step record: work vs run artifacts (D1 UI, P2 cleanup-cleanup)

### Checkpoint D — Run pages
- [ ] `run_probe`, `run_workspace_probe`, `run_question_probe`, `run_record_probe`,
  `changes_probe` green; suites, clippy, fmt pass
- [ ] Live check on the copy-rendered-markdown run: gate names `summary.md`; the test gate
  no longer claims 29 files; triage shows Start at first paint

## Phase 5 — Repos landing and close-out

- [ ] 16 — Repo landing: Needs you → Open in → Status → Flows (S3)
- [ ] 17 — Final sweep and verification

### Checkpoint Complete
- [ ] Every Success Criterion has a named passing probe
- [ ] Both test packages, both clippy commands and both fmt checks pass
- [ ] S1–S6 visible in the running app at 1500×960 and at narrow width
- [ ] No existing guard relaxed to make a test pass
