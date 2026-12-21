# warp-flow reaches harnesses through the warp-agent door

_Status: accepted. Moved from warp-suite, 2026-11-22. Amended 2026-12-19: the
verbs the client actually calls are recorded, and door unavailability waits
before a session exists while a transport loss after it is a failed attempt.
Amended 2026-12-20: the record marks that wait as `waiting_for: warp-agent` and
the app shows it as a warning, not as Waiting on you or an error. Amended
2026-12-21: the client requires protocol 4 and starts the registered
`warp-agent-cli` headless companion on run dispatch; the GUI is not required._

warp-flow does not spawn `opencode` or `dsh` and does not speak either
harness's protocol itself. It attaches to warp-agent's door — `~/.warp/agent/`
`ipc.port` and `ipc.token` — after authenticating it pings and requires
protocol 4 from `app: "warp-agent"`; an old v3 or unknown owner is rejected
with a named `DoorUnavailable` and is never used or killed. The directory
follows the kit's home precedence (`USERPROFILE` before `HOME` on Windows,
`HOME` before `USERPROFILE` elsewhere), matching the registry and the host the
kit starts. It drives sessions through `harness` requests: `harness metadata`
and `models` read the catalog, `harness start`, `harness create`,
`harness send_prompt`, `harness interrupt` and `harness transcript` drive or
read a session, and top-level `subscribe` / `unsubscribe` carry the harness
event stream. It cancels with `harness interrupt` and learns a session's
status from that stream; it does not call `cancel`, `status`, `run-prompt`,
`open-workspace`, `new-chat` or the durable-run queries. The deciding factor is
that the door is already a versioned cross-app contract that carries session
management, streaming, permission cards and cancellation; using it needs no
adapter work, while the alternative moves three compiled-in adapters and their
process lifecycle out of warp-agent.

Considered options: a direct harness client inside warp-flow (works without a
GUI, but duplicates or relocates all three adapters and takes over their
lifecycle); lifting the adapters into a shared kit crate now (cleanest in the
long run, but a large change to a working app before the engine exists).

Consequences: a run dispatch — the app host's step driver and
`warp-flow-cli`'s real `run` — resolves `warp-agent-cli` only beside the
registered `warp-agent` executable, through the shared `warpui-kit-platform`
helper, and starts `warp-agent-cli serve` detached with null stdio and no
Windows console when no protocol-4 host answers. The wait is bounded,
endpoint/token files are re-read on every attempt, and an auth or token
rotation while the host starts is retried. There is no `PATH`,
arbitrary-neighbour or GUI fallback; the GUI is never launched for a run.
Passive reads — the workflow editor's catalog/models, status/metadata lookups
and `--dry-run` — use the passive client and never start a host. Before a
session is created, a missing companion, spawn failure, an old v3/unknown
owner, timeout or persistent auth failure is `Error::DoorUnavailable`: the run
stops in `Waiting` with a note naming the runtime, records no attempt, repair
or edge, spends no attempt budget, shows the warning naming
`warp-agent-cli start` or the update/reinstall path, and retries the step on
resume once the runtime is available. A transport loss after a session exists
is a failed attempt with a repair, because the session's work cannot be
trusted; it is never read as the session's own `blocked` report. A dropped or
overflowing event stream fails the attempt quickly with a repair naming it
rather than waiting out the silence ceiling. The door contract moves in one
window with the warp-flow release; a session made with `harness create` is
external/client-owned and never appears as a chat or a workspace row, so Flow
sessions stay out of the owner's sidebar as long as `open-workspace` and
`run-prompt` are never called (measured). The runtime never auto-continues,
auto-answers, auto-deletes or adopts a Flow-owned session, and Flow's
workflow gates, question/answer files, approvals and retry budgets are
unchanged. The titlebar **Open Warp Agent** action remains an optional GUI
launcher, independent of Flow's own protocol-1 board door, which is unchanged.
