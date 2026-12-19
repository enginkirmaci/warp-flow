# Capability Map: Runs section redesign

Status: approved (2026-12-19)  
Umbrella spec: [`../SPEC.md`](../SPEC.md)

The map was reviewed and approved by the user before any module spec was
written. The only refinement after approval is recorded here: the Run
workspace consumes the held-result approval API from `review-actions`, because
the design shows Approve result on the Run state card as well as in Changes.

| Module id | Responsibility | Depends on |
|---|---|---|
| `runs-foundation` | Shared contracts: seven-lane store model (Paused, counts, current step/task), task progress/intent, per-run view state, history model, shared task/document readers, RunTab contract and the additive door `"paused"` value. No rendered page of its own. | — |
| `review-actions` | Engine/host capabilities: Request changes, Restart from code, Restore last good and later approval of a held result; durable records, budgets, worktree/branch safety and host API. | — |
| `runs-shell` | Title-bar shell: lane-status group and detail, Ctrl-K search, Back/Alt← wiring, list width/auto-fold; Runs repository scope list; seven-column swimlane board, cards, filters and empty states. | `runs-foundation` |
| `new-run` | New run as a page in the detail pane: local-file and repository-document pickers, Sources tabs and large previews, source-only creation, durable copies and creation flow. | `runs-foundation` |
| `run-workspace` | Run head and three-tab strip; Run tab: state focus, persistent waiting question, selected step/task record, Steps rail, Workflow rail, resizable split and Open brief. | `runs-foundation`, `review-actions` |
| `changes` | Changes tab: task rail, review bar, file list/diff, confirmation modals and wiring to review actions. | `runs-foundation`, `review-actions` |
| `documents` | Documents tab: issue-folder list/reader, task checkboxes, Open in Documents and guarded editing of owner files. | `runs-foundation` |

Build order: `runs-foundation` and `review-actions` first (in parallel; their
contracts meet at the host/store boundary) → `runs-shell`, `new-run`,
`run-workspace`, `documents` in parallel → `changes` once the review-action API
and foundation readers are stable → integration, full probes and visual pass.
`changes` may start its UI model against the agreed action interface while the
engine verbs are still landing, but it may not expose an action until the host
call exists.

## Write scopes and ownership

Each module owns the files listed in its spec. Shared integration files
(`src/ui/window.rs`, `src/ui/detail.rs`, `src/ui/screens/mod.rs`, `src/ui/mod.rs`,
`src/theme.rs`, `Cargo.toml`/`Cargo.lock`) have one integration owner per
landing wave. Feature agents add new files and module-owned changes; they do
not race on the shared router files. `runs-foundation` owns the first pass of
the shared types (seven-lane store, view state, history model, shared readers,
RunTab contract); the Plan phase assigns integration checkpoints.

## Parallel work

- Day one: `runs-foundation` (store/contracts) and `review-actions` (core/host,
  new engine files) touch disjoint trees.
- After foundation contracts land: `runs-shell`, `new-run`, `run-workspace` and
  `documents` are parallel across module-owned files. Each writes its own
  probes and does not edit another module's views.
- `changes` joins when the `Host` review-action API and shared `task_read`
  reader are stable.
- Integration files and the umbrella route flush are serialized after the
  module branches land.

## Resolved scope

- Runs pages plus the title-bar shell; Repos/Settings/About are not redesigned.
- Paused is a seventh lane. An open question still wins and keeps the run in
  Waiting on you; abandoned/wontfix records stay in Blocked and are not hidden
  or deleted.
- New run supports local files and real repository Markdown documents, copied
  into the issue folder; source-only creation is allowed. Jira is out.
- Changes review actions are real engine operations with the approved safe
  semantics; a held result can later be approved.
- Documents keeps the reader and the guarded Edit/Save flow for owner files.
- Files, modules and build order follow the module specs under `spec/`.
