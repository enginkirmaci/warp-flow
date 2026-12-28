# ADR-0036: A step disables MCP through Warp Agent's runtime MCP switch, not per-step config files

- Status: accepted
- Date: 2026-12-28

## Context

A flow harness step should be able to run with MCP turned off while the next
step on the same flow can still use MCP. Generating per-step OpenCode agent
variants or custom DSH preset plugins duplicates the flow's agent isolation
machinery and leaves machine-global files behind. Flow's sessions already go
to Warp Agent over the protocol-4 door, and Warp Agent already has a runtime
MCP toggle (`mcp_servers`, `disconnect_mcp`, `connect_mcp`) that touches no
configuration file.

## Decision

- `Step` gains `disable_mcp: bool` (`false` default, omitted from TOML when
  false, harness steps only). The step editor exposes it as **Disable MCP** and
  drops the `Steps at once` chip row (`max_parallel` stays in the schema and
  engine).
- Warp Agent's door gains harness method `mcp_set` (`enabled: bool`, plus the
  usual `directory`/`workspace`/`session` directory selectors) backed by
  `RuntimeService::set_mcp_enabled`, which batches `mcp_servers` +
  `disconnect_mcp`/`connect_mcp` under one adapter lock and rolls back partial
  disconnects on error. On App-scoped `opencode-v2`, `set_mcp_location` scopes
  those HTTP calls to `location[directory]` on the shared OpenCode service.
- `DoorHarness` calls `mcp_set(enabled: false)` for `disable_mcp` steps after
  `harness start` and before `create`, and `mcp_set(enabled: true)` in a drop
  guard on every exit path. A failed `mcp_set` (including an old host without
  `mcp_set` or an adapter such as `dsh` that returns `unsupported:`) fails the
  step closed before any session is created.

## Consequences

- No new OpenCode agent files, DSH preset bundles or config edits are needed
  for `disable_mcp`, and the user's manual MCP toggle is not flipped globally
  on the harness server.
- Two steps in different workspaces on the same shared OpenCode service keep
  independent MCP connection states (verified live: disabling workspace A left
  workspace B `connected`). Concurrent steps in one directory are already
  ruled out by Flow's one-checkout-one-step invariant; per-task steps overlap
  only in separate worktrees.
- Live `disable_mcp` runs require a Warp Agent host running a build that
  includes `mcp_set`; updating `warp-flow` alone is not enough until the host
  is restarted onto that build. An old host refuses `mcp_set` as unsupported
  and the step stops instead of running with MCP on.
