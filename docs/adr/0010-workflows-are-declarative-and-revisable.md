# Workflows are declarative and revisable

_Status: accepted. Moved from warp-suite, 2026-11-22. Amended 2026-12-19: a run
pins the workflow it starts on and reads that copy for its whole life; live
reload at each step boundary and author/reason revision metadata are not
implemented and remain a future feature._

A workflow is a TOML graph of steps, transitions and gates. A repository carries
its template at `.flow/workflow.toml` (created on its first save); a run pins a
copy at `.scratch/<feature-slug>/workflow.toml` (a folder that already carries
one keeps it), and the engine reads that copy once when the run starts and
keeps it for the run's whole life. A changed save of the template writes the
next revision number — the on-disk revision plus one when the file already
exists, or the graph's own next number on the first save — no other revision
metadata is stored in the file, and an earlier revision is never rewritten; a
save that changes nothing is not a revision. An edit made while a run drives
therefore reaches the next run, never the one already driving and never inside
a running session. Live reload at each step boundary, and recording who made a
revision and why, are future features. The deciding factor is that "change the
flow" then becomes one operation with one record: a human editing the file is
always writing a revision, and the revision number says which graph a run used.

Considered options: a fixed pipeline in code (simple, but a new path needs a
rebuild and a live change is impossible); a Rust trait per step as a code DSL
(type-safe, but a user cannot author a step without Rust and a run cannot
rewrite itself); YAML (equivalent in power, but the suite's config files are
TOML).

Consequences: the engine owns a graph interpreter and a revision writer; the
TOML schema is a public interface with its own version field (schema 3 today;
any other schema is refused, ADR-0023); an invalid graph is refused before it
is written or run, and a run keeps the pinned copy it started on, so a save
that validates cannot change a run already driving. A template save reads the
file on disk and refuses a revision another writer has moved past instead of
overwriting that edit or reusing its revision.
