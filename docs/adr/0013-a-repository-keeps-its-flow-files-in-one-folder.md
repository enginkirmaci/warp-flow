# A repository keeps its flow files in one folder

_Status: accepted. 2026-11-22. Amended 2026-12-19: the two-file half is
superseded by [ADR-0015](0015-a-gate-is-a-step.md) — `.flow/flow.toml` is gone,
a gate is a step carrying its own command and folder, and the merge policy is
the merge step's fields; the folder and the template stand. Amended
2026-12-21: the single-flow half is superseded by
[ADR-0028](0028-multiple-flows-per-repository.md) — a repository may hold
additional named flow files beside `workflow.toml`._

A repository warp-flow drives carries flow files of its own: the legacy
workflow template a run copies, and any additional named flows beside it
(ADR-0028). They live in `<repo>/.flow/`:

```text
<repo>/.flow/workflow.toml   the legacy flow template
<repo>/.flow/<id>.toml       additional named flows (ADR-0028)
```

The original decision put two files there — `flow.toml` for the gates and merge
policy and `workflow.toml` for the template — and ADR-0015 removed the first: a
gate is a step and the merge policy is the merge step's fields. The folder
stays, and the template is the repository's legacy flow document; ADR-0028
adds named flows in the same folder without changing the schema.

The deciding factor is that this file is warp-flow's, not the project's. At
the repository root they read as project configuration — a person opening an
unfamiliar checkout has no way to tell `flow.toml` from a build file — and every
repository warp-flow drives grows an entry it did not ask for. One dot-folder
says whose it is, the way `.github/` holds a repository's CI and `.cargo/` its
cargo configuration.

Considered options: the two files at the root (what this replaces — discoverable,
but indistinguishable from project config and two entries per repository);
`flow.toml` at the root and only the template moved (splits one convention
across two places for no gain); a single `flow.toml` holding both the gates and
the graph (one file, but the template is revised on its own schedule and a run
pins a copy of the graph alone, so the two documents have different lifetimes).

Consequences: `warp-flow-core`'s `layout` module owns the path, and neither the
engine nor the app builds it by hand — a reader and a writer that disagree
about the folder is the failure the module prevents. A repository that has
never been driven has no `.flow/` yet, so the first save from
`Repos › Workflow` creates it. The move is a hard cutover: the old root paths
are not read, because a fallback would keep two truths alive and the two
repositories that carried the files were migrated in the same window. An issue
folder's pinned copy is untouched by this: `.scratch/<feature-slug>/workflow.toml`
stays beside its other artifacts, because the issue folder is the protocol
(ADR-0009).
