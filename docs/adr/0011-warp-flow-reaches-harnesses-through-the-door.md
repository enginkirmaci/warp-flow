# warp-flow reaches harnesses through the warp-agent door

_Status: accepted. Moved from warp-suite, 2026-11-22. Amended 2026-12-19: the
verbs the client actually calls are recorded, and door unavailability waits
before a session exists while a transport loss after it is a failed attempt.
Amended 2026-12-20: the record marks that wait as `waiting_for: warp-agent` and
the app shows it as a warning, not as Waiting on you or an error._

warp-flow does not spawn `opencode` or `dsh` and does not speak either
harness's protocol itself. It attaches to warp-agent's door — `~/.warp/agent/`
`ipc.port` and `ipc.token`, protocol v3 — and drives sessions through `harness`
requests: `harness metadata` and `models` read the catalog, `harness start`,
`harness create`, `harness send_prompt`, `harness interrupt` and
`harness transcript` drive or read a session, and top-level `subscribe` /
`unsubscribe` carry the harness event stream. It cancels with
`harness interrupt` and learns a session's status from that stream; it does not
call `cancel` or `status` verbs. The deciding factor is that the door is already
a versioned cross-app contract that carries session management, streaming,
permission cards and cancellation; using it needs no adapter work, while the
alternative moves three compiled-in adapters and their process lifecycle out of
warp-agent.

Considered options: a direct harness client inside warp-flow (works without a
GUI, but duplicates or relocates all three adapters and takes over their
lifecycle); lifting the adapters into a shared kit crate now (cleanest in the
long run, but a large change to a working app before the engine exists).

Consequences: warp-agent must be running for any step to execute. When the door
is unavailable before a session is created — a missing endpoint, a refused
connection — the run stops in `Waiting` with a note naming the door, records no
attempt, repair or edge, spends no attempt budget, and retries the step on
resume once the door is available. A transport loss after a session exists is
a failed attempt with a repair, because the session's work cannot be trusted;
it is never read as the session's own `blocked` report. A dropped or
overflowing event stream fails the attempt quickly with a repair naming it
rather than waiting out the silence ceiling. The door contract moves in one
window with the warp-flow release; a session made with `harness create` never
appears as a chat or a workspace row, so flow sessions stay out of the owner's
sidebar — as long as `open-workspace` is never called (measured).
