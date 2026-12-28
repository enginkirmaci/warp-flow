# A question step may ask select, multi or text, and only a person answers

_Status: accepted. 2026-12-27. Implemented: `ask`/`options` on question steps,
engine answer validation and the waiting-card controls, editor Ask/Options rows
and diagnostics; probes in `run_question_probe.rs` and `workflow_probe.rs`._

## Context

Question steps always ask a yes/no approval (`approve`, options `yes, no`), and
that is the only shape the engine writes (`run/state.rs`). A flow that needs a
choice among named alternatives, a set of options, or a free-text answer has to
wrap it in a harness session or a gate, losing the engine's durable
wait-for-a-person record. The flow language needs typed questions without
introducing auto-approval, timeouts or a way to continue without an answer.

## Decision

A `kind = "question"` step may declare:

- `ask = "approve"` (the default when omitted) — the existing yes/no approval
  with `options: yes, no`; `answer_no` and `answer_yes` edges keep their
  meaning.
- `ask = "select"` — `options = ["A", "B", ...]` is required; the person picks
  exactly one option; `answer: <option>`.
- `ask = "multi"` — `options` is required; the person picks one or more
  options; `answer: a, b` (comma-separated unique option values).
- `ask = "text"` — no options; the person writes non-empty text;
  `answer: <text>`.

`ask` and `options` are legal only on question steps; `options` is required for
`select`/`multi`, refused for `approve`/`text`, and its entries are unique,
non-empty, trimmed strings of bounded length — 1 to 20 entries, each at most
120 characters, with no commas or control characters (the comma-separated
`options:`/`answer:` line is the wire form). A free-text answer is non-empty,
trimmed and bounded at 4000 characters; literal newlines collapse to spaces in
the single-line front-matter writer. An edge triggered by
`answer_yes`/`answer_no` is refused on a typed question (`select`/`multi`/
`text`), because those answers are not yes/no; a typed question has no
outgoing answer edge and proceeds to its dependents once a valid answer is
recorded. The engine writes the question file with `kind:`, `options:` when
relevant, `state: open`, `asked_by:`, the task when per-task, and the nonce of
ADR-0031. The answer is accepted only from that recorded question file.

An answer that is missing, empty, not one of the options, or (for `approve`)
neither yes nor no blocks the run with a repair naming the answer and the
allowed values; it is never read as a default or as permission. There is no
timeout, default option, auto-answer or auto-continue: the run waits until a
person writes an answer. A harness step's own `ask` question stays a free-text
question written by the session; typed `ask` applies to `question` steps.

The waiting card renders one control for the declared shape — a single-choice
list for `select`, a checkbox group for `multi`, a text area for `text` — with
the same keyboard, focus and read-only-facts rules as the approve card. The
CLI's `answer` writes the same `answer:` field. The flow editor exposes `ask`
and the option rows and validates them with the engine's diagnostics.

## Compatibility

Existing flows without `ask` are `approve` and keep their behaviour. Existing
question files and records are read as before; the rest of a `question`
step's fields are unchanged.
