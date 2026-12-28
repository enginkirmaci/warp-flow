# Commit points are durable obligations; timeouts end the whole process tree

_Status: accepted. 2026-12-27. Implemented: `pending_commit` markers and
retry (`trust_probe.rs`), the shared process-group helper (`process.rs`) used by
gates and timed git, the git-common-dir run lock, and restore-before-destroy in
`review.rs` (probe in `review_probe.rs`). The run's close is `status: closing`
while `pending_commit: done` is owed._

## Context

The engine's two record commits (`flow: issue` at the start and `flow: done`
at the close) were best-effort. A git failure or a crash between writing
`run.md` and committing left a run that either never retried its start commit
or looked closed with its closing commit missing (EN-05). A timeout on a gate
or on git killed only the direct child, so a command that started its own
process group outlived the timeout and kept the output pipe open (RSK-03,
RSK-04). The run lock lived in `.git/` only when `.git` is a directory, so two
linked worktrees of one repository could drive two runs at once (RSK-05).
Restore-last-good removed the worktree and reset the branch before the paused
record was written, so a crash in between lost the work with an unchanged
record (RSK-08).

## Decision

**A record commit is an obligation recorded before it is attempted.**
`run.md`'s front matter carries `pending_commit: issue` or `pending_commit:
done` while the matching commit is owed. The engine writes the record and the
marker first, stages only the issue folder (`git add -- .scratch/<slug>`), and
commits; only after the commit succeeds does it clear the marker with a second
write. Any load/resume that sees a pending marker retries that commit before
any step runs (or before reporting the run closed). A run with `pending_commit:
done` is not closed to the person until the commit has succeeded; `status`
reports it as closing/pending, and the CLI and app do not present it as
finished. Commit messages are the existing `flow: issue` / `flow: done`, so a
retried obligation produces the same commit a fresh run would.

**A timeout kills the group, and capture is bounded.** Gate commands run in
their own process group (a new session on Unix, a job/`taskkill /T` on
Windows); on timeout the engine sends TERM to the group, waits a short grace,
then KILLs the group. The gate capture is capped while the command runs (the
existing full-log bound, last 2 MiB), so a noisy command cannot fill the disk
before being killed. Git commands the engine runs under a timeout use the same
process-group helper, so a hook, credential helper or ssh child cannot hold
the pipe open past the timeout.

**The run lock lives in the git common directory.** `lock::acquire` resolves
the repository's common git directory (`git rev-parse --git-common-dir`) so
every linked worktree and the main checkout share one lock. The lock's owner
line keeps naming pid, program and since; the program name is the basename the
process was invoked as (e.g. `warp-flow-cli`) so a peer can tell which process
holds it. The preflight doctor uses the same path.

**A destructive restore is recorded before it destroys.** Restore last good
writes the paused record (and a `**Record:**` note that the restore is being
applied) before it resets the task branch or removes its worktree. If the
branch reset then fails, the run stays paused and a repair names the failure;
a crash after the record leaves the work on the branch instead of losing it
with no record. On the next resume the recorded paused state is the truth.

**Install serialization** (ADR-0030, amended in Wave 2) already runs through a
per-agent lock and atomic skill-root swap; this ADR does not change it.

## Costs

Every engine commit point now writes `run.md` twice (before and after the
commit). A run that dies between the commit and the clear marker retries the
commit; git treats the identical commit as a no-op or creates an empty commit
if the first one landed — the retry checks whether `HEAD` already carries the
same tree/message for that issue folder and then clears the marker.
