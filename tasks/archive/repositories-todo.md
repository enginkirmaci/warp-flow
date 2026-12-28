# Repositories — Add, flows and flow detail — task list

Plan: [`repositories-plan.md`](repositories-plan.md) · Spec: [`../../SPEC-repositories.md`](../../SPEC-repositories.md)
· Map: [`../../spec/capability-map-repositories.md`](../../spec/capability-map-repositories.md)

## Phase 1 — Foundations

- [x] 01 — Flow-set engine module (`flow-store`)
- [x] 02 — Prepare with selected flow (`flow-store`)
- [x] 03 — Store flow summaries and cache (`flow-store`)
- [x] 04 — Repository facts model and parsers (`repo-facts`)
- [x] 05 — Repository facts provider and cache (`repo-facts`)

### Checkpoint A — Foundations
- [x] Both full test packages pass; build, clippy and both fmt checks pass

## Phase 2 — Runs and authoring backend

- [x] 06 — New run flow choice and create-time pin (`flow-run`)
- [x] 07 — Host and CLI flow selection (`flow-run`)
- [x] 08 — Authoring core draft module (`agent-author`)
- [x] 09 — Authoring host and isolated draft worker (`agent-author`)

### Checkpoint B — Runs and authoring backend
- [x] New run pin, Host/CLI selection and authoring core/host pass with fake doors
- [x] Target no-write/cleanup invariants proven; both suites, clippy and fmt pass

## Phase 3 — Feature components

- [x] 10 — Add repository page component (`repos-add`)
- [x] 11 — Flow detail presentation and screen (`flow-views`)
- [x] 12 — Flow-scoped editor (`flow-views`)
- [x] 13 — Example workflow picker and preview (`flow-compose`)
- [x] 14 — Draft generation and Add flow (`flow-compose`)
- [x] 15 — Repository flow view and list counts (`repos-flows`)

### Checkpoint C — Feature components
- [x] Component probes pass; both full suites, clippy and both fmt checks pass

## Phase 4 — Integration

- [x] 16 — Benim Repos route and Flow detail hand-off (`repos-flows`)
- [x] 17 — Add repository route and entry (`repos-add`)
- [x] 18 — Template hand-off, history and refresh integration (`repos-flows`)
- [x] 19 — Regression probe sweep (all modules)
- [x] 20 — Final verification and close-out (all modules)

### Checkpoint D — Integration
- [x] Repos default, Add page, Flow detail, editor hand-off, Template/Back,
  history/search and refresh are wired and covered
- [x] Both suites, clippy and fmt pass; manual check at 1500×960 and ≤1180 px

### Checkpoint Complete
- [x] All tasks checked; both test packages, both clippy commands and both fmt
  checks pass; specs/docs updated; no prototype/network/live-agent paths
