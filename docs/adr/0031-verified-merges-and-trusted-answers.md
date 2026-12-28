# A task resolves only through a verified merge, and an answer only from the recorded question

_Status: accepted. 2026-12-27. Implemented and covered by
`crates/warp-flow-core/tests/trust_probe.rs`; for a flow with no merge step the
git-verified `**Merged:**` commit with the matching `Flow-Branch:` trailer is
the whole check (no merge row can exist). `merge::verify_task_merge` is the one
verification function, extended for PR mode by ADR-0035._

## Context

A run's sessions receive the absolute path of the issue folder and write there.
The engine reads several of those files back as facts: a task's
`**Status:** resolved`, the answer in a question file, the pinned
`workflow.toml`, and `run.md` itself. A prompt-injected session can therefore
claim that a task is done (and have cleanup delete its branch), answer a
question another step asked, or edit the pin between a crash and a resume
(RSK-01 in the engine audit).

No file in an all-writable folder can be cryptographically trusted. What can
be done is to stop accepting a bare claim where the engine can check a
consequence in git or in the record it itself wrote.

## Decision

**A resolved task must show a merge the repository can verify.** A task counts
as settled for a per-task step only when all of these hold:

- its `**Status:**` is `resolved` (or the separate skipped disposition of
  ADR-0033, which never counts as merged);
- its `**Merged:**` names a commit that exists in the repository and is an
  ancestor of the integration base (`main`);
- the run's `run.md` replay records a successful merge row for that task;
- for a `mode = "local"` merge, the merge commit carries `Flow-Branch:` equal
  to the task's recorded `**Branch:**`, as the engine's own squash commit
  writes it; for a PR merge (ADR-0035) the commit must satisfy the check in
  that record instead (the PR's merge commit is an ancestor of the base and
  the record names the PR number and head).

A flow with no merge step can never write a merge row (for example a
cleanup-only flow pinned after the merge); for such a flow the git-verified
`**Merged:**` commit with the matching `Flow-Branch:` trailer is the whole
check, so a legitimately merged task is not reopened for a row its flow cannot
write.

A task marked `resolved` without such a merge is **not settled**: its per-task
steps stay outstanding and the merge runs for it again (or the run blocks
with a repair naming the unverified task). A `merged` row in `run.md` for a
task whose merge does not verify is dropped by replay, so the row alone cannot
complete a step. A closed record (`done`/`merged`) that carries such a task is
reopened to `blocked` on load with a repair naming the task, so a forged
record is not allowed to look finished.

**An answer is read only from the question the engine recorded it was waiting
on.** When the engine opens a question step's file, or adopts a harness's ask,
it writes `waiting_question: <path relative to the issue folder>` and a fresh
`waiting_nonce:` into `run.md`'s front matter. The engine-authored question
file carries the same nonce. An answered file is accepted only when it is that
recorded path with that nonce; another question file, a newer numbered file, or
an answered copy left on disk does not count. Legacy records without
`waiting_question` keep the newest-file rule and gain the binding the next time
they wait.

**The pin is hashed into the record.** When an issue is pinned, `run.md`
records `pin_hash:` (SHA-256 of the pinned `workflow.toml` bytes) and, when a
policy is pinned, `policy_hash:` (the policy's content hash). Every load and
resume recomputes the hashes and refuses to drive the run when they differ,
naming the file; the record and the pin are left untouched for a person. A
legacy record with no hash gains one on its next engine write.

**Replay trusts less.** In addition to dropping unverified merge rows, replay
treats a per-task step's completion as its rows plus the task's verified
settlement; `resolved` status alone no longer completes any step.

## What this does not claim

A session that can write the whole issue folder can still forge a `run.md` row
and point at a real merge commit, or answer the recorded question file
directly. This raises the bar from "one file write" to "a matching verified
commit, the recorded path and the nonce". A real boundary needs a trust root
outside the repository (a machine key, a signed receipt); that is a later ADR.
The engine never deletes a branch on the strength of an unverified `resolved`.
