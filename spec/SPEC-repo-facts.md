# Spec: Repository facts — offline provider — V1

Status: implemented  
Depends on: none  
Umbrella: [`../SPEC-repositories.md`](../SPEC-repositories.md) · Map:
[`capability-map-repositories.md`](capability-map-repositories.md)

## Objective

Provide the real repository facts the Add repository page and the repository
view show — branch, working tree, sync, remote/owner, language/build, last
commit and README — from local git and files, with honest loading/unknown/error
states. No `gh`, network, Warp Station IPC or shared kit is involved in V1.

Success: the Add page can preview a candidate folder before it is added, the
repository strip shows the same facts after adding, and every value is derived
from the repository or is explicitly unknown. Facts load off the UI thread,
are cached, and never change the repository or settings.

## Current behavior

- Warp Flow's store knows only repository path/name, git root, a raw dirty
  boolean, a note, a gate count and runs. The repository detail shows owner,
  branch, sync, language/build and commit but no README; the Add page shows the
  README fact before adding the repository.
- Warp Station computes similar facts with `git2`, `gh` and README reads, but it
  is a separate app; its headless crate is not a shared kit, its door has only
  `focus`, and its cache is partial/stale. Warp Flow does not depend on it.
- The existing worktree helper resolves the git root; the README/doc discovery
  used by New run is narrow (README.md/docs). Markdown rendering is available
  through `warpui-kit-markdown`.

## New behavior

### Facts model

Provide a typed `RepoFacts` (names may be refined in Plan) with:

- **Identity/location:** canonical repository root (git root when present),
  configured/display path, whether it is a git repository.
- **Branch:** current branch, or a detached/unborn indicator; unknown when
  unavailable.
- **Working tree:** `Clean` or the count of uncommitted files (modified,
  staged, untracked) from a local `git status --porcelain` probe; no claim about
  `main`/merge policy. Unknown on probe failure.
- **Sync:** local tracking state only — ahead/behind counts and whether an
  upstream/remote exists; never fetch or contact a remote. Display local
  knowledge honestly (for example `ahead 1`, `2 to pull`, `in sync`,
  `no remote`).
- **Remote/owner:** the `origin` remote URL when present, and an owner/repo
  parsed from GitHub-style HTTPS, SSH or `ssh://` forms. No remote means no
  owner; a host-only or non-parseable remote yields the remote host/path, not a
  guessed owner.
- **Language/build:** inferred from markers at the root — for example
  `Cargo.toml` → `Rust · Cargo`, `CMakeLists.txt` → `C++ · CMake`,
  `package.json` → `JavaScript/TypeScript · npm|pnpm|yarn` when determinable,
  `go.mod` → `Go · go`, `*.csproj`/`*.sln` → `C# · MSBuild`, `build.gradle*` →
  `Java/Kotlin · Gradle`. A repository with no recognized marker shows no
  language/build rather than a guessed one. Build tool names are not a promise
  that the build has been run.
- **Last commit:** short hash, subject and commit time for the latest commit;
  none when the repository has no commits. The UI formats the relative age.
- **README:** path and text of the first existing README candidate
  (`README.md`, `readme.md`, `Readme.md`, `README.markdown`, `README`), capped
  at a sane byte limit; unreadable/non-UTF-8/oversized files are reported as
  unavailable rather than partially decoded as if complete.
- **State:** `loading`, `ready` or `error`, with an error message that names
  what failed. Individual absent facts are not errors.

No field may be populated from prototype fixtures or Warp Station's cache.

### Provider and cache

- A new app-side provider module (for example `src/repo_facts.rs`) exposes
  pure parsing/inference helpers and an asynchronous load path for a path or git
  root. Git commands run in the background, never inside a render function.
- It works for any candidate folder on the Add page and for a configured
  repository; it resolves the git root with the existing worktree helper when
  the folder is a git repository, and tolerates non-git folders (fact fields
  unavailable; the existing "not a git repository" add behaviour stays).
- Results are cached in memory per resolved path with a bounded staleness
  window and a generation guard so late results for an old path/query cannot
  overwrite the current panel. There is no persistent facts cache file.
- A failing git probe is shown as an error/unavailable state, not a reason to
  block adding a valid directory. Facts loading never blocks the add action.
- The provider is read-only: it never stages, commits, fetches, checks out,
  creates folders or writes settings. It does not run `gh` or open sockets.

### Consumed by

- `repos-add`: candidate facts panel on the Add page (loading→ready/error) and
  the facts after adding.
- `repos-flows`: repository strip above the flow cards (compact, no README row;
  the README is not painted in that view).
- Formatting stays in the UI; the provider returns data, not painted rows. The
  Add page's read-only markdown reader may render the README there; the
  repository flow view does not paint it.

## Tech Stack

Rust app code; local `git` CLI via existing worktree/platform helpers; standard
filesystem reads; existing `warpui-kit-markdown` for README rendering. No
`git2`, `gh`, HTTP client, new crate or shared Warp Station dependency in V1.
Any such addition is an Ask-First boundary.

## Commands

- `cargo test --locked -p warp-flow` (facts unit tests and UI probes)
- `cargo test --locked -p warp-flow-core` (must stay green)
- `cargo clippy --locked --all-targets -- -D warnings` and both fmt checks.

## Project Structure

```
src/repo_facts.rs        new: RepoFacts model, pure parsers/inference and the
                         async read-only provider + cache
src/ui/repos_add.rs      candidate facts panel (owned by repos-add)
src/ui/repo_flows.rs     facts strip/README (owned by repos-flows)
tests/repo_facts_probe.rs / unit tests
```

`repo-facts` owns the facts model and provider. It does not own Add-page state,
repository routing, flow cards or the store scan; consumers depend on its
contract and do not each re-run git.

## Code Style

- Pure functions for remote parsing, manifest detection, commit/README
  selection and age-independent facts; side-effecting probes are isolated and
  cancellable.
- Use existing helpers for git/root resolution and path display; explicit
  error strings; never `unwrap` in a probe/result path.
- Do not put facts into `Snapshot`/the board door's serialized payload in V1;
  they are loaded for the visible/candidate repository (this avoids schema
  change and scan churn).

## Testing Strategy

- Unit tests with scratch repos: Cargo and CMake markers, package manager
  scripts, no recognized manifest, remote parsing (HTTPS/SSH/none), branch,
  detached and unborn HEAD, clean and uncommitted states, ahead/behind with and
  without upstream, last commit, no commits, README candidates and
  missing/non-UTF-8/oversized README.
- Provider/cache tests: stale result cannot overwrite a newer path, bounded
  staleness, non-git folder tolerated, git failure surfaced as error, no writes
  to the repository, no `gh`/network invocation (code/behaviour assertion).
- UI probes cover loading/ready/error presentation in Add and repo strip using
  seeded scratch repos and a deterministic provider hook; no real network.
- Both suites, clippy and fmt pass.

## Boundaries

- **Always:** read only local repository state; run probes off the UI thread;
  report unknown/unavailable facts honestly; keep the candidate path usable for
  add even when facts fail; cache with generation safety.
- **Ask first:** adding `git2`, a GitHub HTTP client, `gh`, a shared Warp
  Station kit/IPC, a persistent cache or adding facts to the door/snapshot
  schema; changing README filename rules beyond this spec.
- **Never:** run `gh` or any network request; fetch/pull/stage/commit/write to
  the repository; invent owner/language/build/commit/README values; show stale
  facts for a different path; block render on git or disk I/O.

## Success Criteria

1. On the Add page, a typed candidate path loads its facts off-thread and
   presents branch, tree, sync, remote/owner, language/build, last commit and
   README when available, with honest unknown/error states; adding still works
   when facts cannot be read and for accepted non-git folders.
2. The repository flow view shows the same compact facts strip for the selected
   repository (branch, tree, sync, remote/owner, language/build, last commit);
   the README is not painted there — a README candidate is read and
   rendered/excerpted only on the Add repository page; no value is copied from
   Warp Station fixtures.
3. No fact load starts a network process, modifies the repo or blocks the UI;
   cache/generation tests prove stale loads cannot leak across paths.
4. Both test suites, clippy and fmt pass.

## Out of Scope (Deferred)

- GitHub-only fields (`gh` primary language, topics, license, PR/issue counts),
  Station tags, Warp Station IPC or a shared facts kit.
- Fetching/pulling, git history browsing beyond the last commit, README
  editing, full Documents viewer integration or background scanning of every
  configured repository's facts.
- Persisting facts in settings, snapshots or the board door payload.
