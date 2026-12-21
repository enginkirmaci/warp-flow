# A repository may hold more than one flow

_Status: accepted. 2026-12-21. Supersedes the one-flow-document half of
[ADR-0013](0013-a-repository-keeps-its-flow-files-in-one-folder.md) and
[ADR-0015](0015-a-gate-is-a-step.md): `.flow/` may now hold named flow files
beside `workflow.toml`; the folder, the gate-as-a-step and the merge-step
policy decisions stand._

A repository keeps every flow it owns in `.flow/`, with one legacy slot and any
number of named files:

```text
<repo>/.flow/workflow.toml   the legacy slot: the default flow, and the first
                             flow of a repository that has no flow files
<repo>/.flow/<id>.toml       an additional named flow
```

There is no manifest, no index and no new schema field: `Workflow` stays schema
3, each file carries its own revision, and a run still pins the graph it starts
on at `<issue>/workflow.toml`. A repository whose `.flow/` has no flow files
writes its first flow into the legacy slot, so a new single-flow repository is
byte-for-byte the same shape as every existing one; further flows are named
files. An existing legacy file is never migrated, rewritten or renamed by a
read, scan, resolution or addition, and its embedded `Workflow.name` remains
its identity even when that name would not be a valid named flow id.

## Identity

- A named flow's id is its file stem and must equal its embedded
  `Workflow.name`. The id is one to 48 characters of `[a-z][a-z0-9-]*`, starting
  with a lowercase ASCII letter; `workflow` is reserved for the legacy slot.
  The grammar lives in `warp-flow-core::flows`, not in a view or the app model.
- A legacy flow's identity is its embedded `Workflow.name`; no grammar is
  imposed on a legacy name that is already on disk, so existing repositories
  keep working.
- Identities are unique across the whole set, legacy and named together. A
  discovered set with two flows claiming the same identity is refused with an
  error naming both files; creating a flow whose name already exists is
  refused. A broken named file still occupies its slot id, so it participates
  in the uniqueness check even while its content is being reported as broken.

Discovery reads `.flow/workflow.toml` and `.flow/<valid-id>.toml` files only.
Unrelated files and subdirectories (even one named `*.toml`) are ignored. A
file in a flow slot that cannot be read, does not parse, fails validation, or
for a named flow declares a name other than its id is returned as an entry
with its problem recorded; it is not hidden. The flow set is listed legacy
first, then named ids in order.

## Default and selection

For an unpinned issue, resolution is:

1. an explicit flow selection, read and validated by that identity;
2. otherwise the legacy flow, when it exists;
3. otherwise the sole flow, when there is exactly one;
4. otherwise an ambiguity error naming the available flows. The engine never
   picks the first of several named flows.

A broken chosen flow is an error naming the flow and its problem; the engine
does not fall back to another valid flow. A broken extra flow does not break a
valid legacy default, because it is not the chosen flow. (`prepare` consumes
these rules in the next task; an existing `<issue>/workflow.toml` pin always
wins and a conflicting explicit selection is refused there.)

## Creation and edits

Creating a flow is create-if-absent and separate from saving an edit:

- the graph, its name and the id grammar are validated before the filesystem is
  touched;
- a repository with no flow files writes the legacy slot; any other repository
  writes `.flow/<id>.toml`, even when the legacy slot is free;
- the new file is written at revision 1 whatever revision the input carried;
- the destination path must not exist. The flow is fully written to a temporary
  file and hard-linked into place, so the destination appears complete and two
  concurrent creators cannot overwrite each other: one link succeeds, the other
  fails with a collision;
- an unreadable (unparseable) legacy file blocks adding a flow, because its
  embedded identity cannot be read and uniqueness cannot be checked; a legacy
  file whose graph fails validation still has a readable identity, and a broken
  named file with a different slot id does not block an addition;
- a failed creation removes its temporary file and leaves existing files as they
  were.

Edits keep `Workflow::save` as the writer: a changed graph appends the on-disk
revision, a no-op save writes nothing, and a stale in-memory revision is
refused instead of overwriting another writer's edit.

## Considered options

- **A manifest or index file** naming the flows and their order: rejected. It
  would be a second truth beside the files, needing its own schema, revision
  and repair rules, for no property the folder cannot express.
- **A `[flow]` table or `id` field inside the workflow**: rejected. It changes
  schema 3 and splits a named flow's identity between two places; the file name
  and `Workflow.name` already carry it.
- **Letting `Workflow.name` differ from the file name**: rejected. A selection
  by id would then have to search file contents, and two files could silently
  share a name; equality keeps the id checkable from the path and content
  together.
- **Replacing the legacy slot on the first new flow, or migrating legacy files
  to named ones**: rejected. Reads, scans and additions must not rewrite a
  repository's existing flow, and a pinned run's provenance is its own copy.
- **Falling back to a valid flow when the default is broken**: rejected. It
  would run a different graph than the one a person expects and hide the file
  they need to fix.
- **Create by rename over the target after an existence check**: rejected. Two
  creators can both pass the check, and the rename would overwrite one of them.

## Consequences

`warp-flow-core::layout` owns the paths (legacy, named, pinned) and
`warp-flow-core::flows` owns identity, discovery, resolution and creation; the
app store and views shape or call those rules and never build `.flow` paths.
The store must stamp and invalidate the whole flow set, not only
`workflow.toml`. The legacy slot remains the default so existing single-flow
repositories load, edit, resolve and pin exactly as before, and old pinned
copies are untouched. A repository can be ambiguous (several named flows and no
legacy default); New run and the CLI must present an explicit choice rather
than guessing. No flow id is added to `run.md`, and no new issue-folder record
is introduced.
