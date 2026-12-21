//! Offline repository facts for the Add page and the repository view.
//!
//! Everything in this module is read from the local folder: a few read-only
//! `git` children, root manifest reads and a README read. It never runs `gh`,
//! opens a socket, fetches, pulls, stages, commits or checks out, and it never
//! writes a file or a setting. A fact that cannot be determined stays
//! `Unknown`/`None`; a failed probe is an error that names what failed.
//!
//! The parser helpers are pure and unit-tested. [`probe`] is the blocking
//! probe: call it on the UI's background executor, never in a render path.
//! [`FactsProvider`] holds the in-memory cache and the generation guard for
//! one panel: [`FactsProvider::request`] sets the state to `Loading` or a
//! fresh cached `Ready`, the probe runs off-thread, and
//! [`FactsProvider::complete`] adopts its answer only while its token is
//! still the newest, so a late answer for an old path cannot overwrite the
//! current one.
//!
//! ```ignore
//! let request = provider.request(path);
//! if let FactsRequest::Probe { token, path } = request {
//!     let result = cx
//!         .background_executor()
//!         .spawn(async move { repo_facts::probe(&path) })
//!         .await;
//!     provider.complete(token, result);
//! }
//! ```
//!
//! A folder that is not a git repository is a successful reading with
//! `is_git: false` and the git-derived fields `Unknown`/`None`; its root
//! manifests and README are still real filesystem facts and are read. A
//! missing/unreadable folder or a failed git probe is an `Err`.
//!
//! Caching is in memory, per requested path resolved to an absolute,
//! normalized path, for the bounded [`CACHE_TTL`]. There is no persistent
//! cache file. The git root is resolved with the core worktree helper.

use std::collections::HashMap;
use std::fs;
use std::path::{Component, Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde_json::Value;
use warp_flow_core::Error as CoreError;
use warp_flow_core::worktree::Repo;

use crate::store;

/// How long a probed reading may be served from the in-memory cache.
pub const CACHE_TTL: Duration = Duration::from_secs(10);

/// The README byte cap. A larger README is reported unavailable, never
/// truncated into something that reads as the complete file.
pub const README_MAX_BYTES: u64 = 256 * 1024;

/// The README candidates at the repository root, in the order they win.
pub const README_CANDIDATES: [&str; 5] = [
    "README.md",
    "readme.md",
    "Readme.md",
    "README.markdown",
    "README",
];

/// Branch and HEAD state for a repository.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Branch {
    /// A checked-out local branch.
    Named(String),
    /// HEAD is detached at a commit; the value is the commit's short id.
    Detached {
        /// The first seven characters of the detached commit id.
        commit: String,
    },
    /// The checked-out branch has no commits yet (unborn HEAD).
    Unborn(String),
    /// Not a git repository, or the status probe did not report a branch.
    Unknown,
}

/// The working tree's uncommitted state.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WorkingTree {
    /// `git status` reported no modified, staged or untracked entries.
    Clean,
    /// The number of modified, staged or untracked entries `git status`
    /// reported (one entry per file, renames counted once).
    Uncommitted(usize),
    /// Not a git repository, or the status probe did not report a tree.
    Unknown,
}

/// Local tracking state against the branch's configured upstream.
///
/// Only local refs are read: nothing here fetches or contacts a remote, so the
/// counts describe what the last local update knew.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Sync {
    /// The branch and its upstream point at the same commit.
    InSync,
    /// The branch has commits its upstream does not have.
    Ahead(u32),
    /// The upstream has commits the branch does not have.
    Behind(u32),
    /// Both sides have commits the other does not have.
    Diverged {
        /// Commits on the branch that are not on the upstream.
        ahead: u32,
        /// Commits on the upstream that are not on the branch.
        behind: u32,
    },
    /// There is a remote, but the current branch tracks no upstream.
    NoUpstream,
    /// The repository has no remotes at all.
    NoRemote,
    /// Not a git repository, or git reported an upstream without counts.
    Unknown,
}

/// The owner and repository name parsed from an `owner/repo` remote path.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct OwnerRepo {
    /// The first path segment.
    pub owner: String,
    /// The second path segment, without a trailing `.git`.
    pub repo: String,
}

/// The `origin` remote URL and the host/path/owner it contains.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Remote {
    /// The URL as the local git configuration reports it.
    pub url: String,
    /// The host when the URL names one (scheme or scp-like form).
    pub host: Option<String>,
    /// The repository path, with a trailing slash and `.git` removed, when
    /// the URL has one. A non-URL remote keeps its path as written.
    pub path: Option<String>,
    /// The owner and repository when the path is exactly two segments and the
    /// URL names a host. A host-only or longer path never yields a guessed
    /// owner.
    pub owner_repo: Option<OwnerRepo>,
}

impl Remote {
    /// The owner, when the remote has the `owner/repo` shape.
    pub fn owner(&self) -> Option<&str> {
        self.owner_repo.as_ref().map(|repo| repo.owner.as_str())
    }

    /// The repository name, when the remote has the `owner/repo` shape.
    pub fn repo(&self) -> Option<&str> {
        self.owner_repo.as_ref().map(|repo| repo.repo.as_str())
    }
}

/// The language and build tool inferred from root manifest markers.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LanguageBuild {
    /// The language label, such as `Rust` or `C++`.
    pub language: String,
    /// The build tool, when the root markers determine one (for example
    /// `Cargo`, `CMake`, `npm`, `pnpm` or `yarn`).
    pub build: Option<String>,
}

/// The latest commit on HEAD, read from local history.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LastCommit {
    /// Git's abbreviated commit id.
    pub short_hash: String,
    /// The commit's subject.
    pub subject: String,
    /// The commit time, which the UI formats as a relative age.
    pub time: SystemTime,
}

/// Why an existing README has no available text.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ReadmeProblem {
    /// The bytes are not valid UTF-8.
    NotUtf8,
    /// The file is larger than the cap; no partial text is treated as the
    /// complete README.
    TooLarge {
        /// The file's size in bytes.
        bytes: u64,
        /// The cap that was exceeded.
        limit: u64,
    },
    /// The file could not be read.
    Unreadable(String),
}

/// The repository's README fact.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Readme {
    /// No README candidate exists at the repository root.
    Missing,
    /// The first existing candidate was read completely within the cap.
    Ready {
        /// The candidate's path relative to the repository root.
        path: PathBuf,
        /// The complete UTF-8 text.
        text: String,
    },
    /// A candidate exists but cannot be shown completely; nothing is
    /// partially decoded as if it were the whole file.
    Unavailable {
        /// The candidate's path relative to the repository root.
        path: PathBuf,
        /// What kept the file from being shown.
        problem: ReadmeProblem,
    },
}

/// Everything a repository panel shows, read from the local folder.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RepoFacts {
    /// The requested folder resolved to an absolute, lexically normalized
    /// path.
    pub path: PathBuf,
    /// `path` as a person reads it, through the app's path-display helper.
    pub display_path: String,
    /// Whether `path` is inside a git checkout.
    pub is_git: bool,
    /// Git's top-level folder when `is_git`.
    pub root: Option<PathBuf>,
    /// Branch/HEAD state; `Unknown` for a non-git folder or an unreported
    /// branch.
    pub branch: Branch,
    /// The working tree's uncommitted state; `Unknown` for a non-git folder.
    pub working_tree: WorkingTree,
    /// Local tracking state; `Unknown` for a non-git folder or an upstream
    /// without counts.
    pub sync: Sync,
    /// The `origin` remote when configured; `None` when there is none.
    pub origin: Option<Remote>,
    /// Language and build inferred from root marker files; `None` when no
    /// marker matches (never a guess).
    pub language_build: Option<LanguageBuild>,
    /// The latest commit; `None` when the repository has no commits or is not
    /// a git repository.
    pub last_commit: Option<LastCommit>,
    /// The README fact.
    pub readme: Readme,
}

/// The branch, working-tree and tracking facts parsed from one status probe.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StatusFacts {
    /// Branch/HEAD state.
    pub branch: Branch,
    /// The working tree's uncommitted state.
    pub working_tree: WorkingTree,
    /// The configured upstream name, when git reports one.
    pub upstream: Option<String>,
    /// `(ahead, behind)` when git reports it; only meaningful with an
    /// upstream.
    pub ahead_behind: Option<(u32, u32)>,
}

impl StatusFacts {
    /// The tracking state this reading supports, given whether the repository
    /// has any remote at all.
    ///
    /// An upstream with counts reports the counts; an upstream without counts
    /// is `Unknown`, never "in sync". Without an upstream the answer is
    /// `NoRemote` when there are no remotes and `NoUpstream` otherwise.
    pub fn sync(&self, has_remote: bool) -> Sync {
        match (&self.upstream, self.ahead_behind) {
            (Some(_), Some((0, 0))) => Sync::InSync,
            (Some(_), Some((ahead, 0))) => Sync::Ahead(ahead),
            (Some(_), Some((0, behind))) => Sync::Behind(behind),
            (Some(_), Some((ahead, behind))) => Sync::Diverged { ahead, behind },
            (Some(_), None) => Sync::Unknown,
            (None, _) if !has_remote => Sync::NoRemote,
            (None, _) => Sync::NoUpstream,
        }
    }
}

/// What one path's facts panel shows right now.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FactsState {
    /// The probe for `path` has not answered yet.
    Loading {
        /// The path being probed.
        path: PathBuf,
    },
    /// The probe answered with a complete reading. The reading is boxed so
    /// the state enum stays small.
    Ready(Box<RepoFacts>),
    /// The probe failed; `message` names what failed.
    Error {
        /// The path whose probe failed.
        path: PathBuf,
        /// Why the probe failed.
        message: String,
    },
}

impl FactsState {
    /// A loading state for `path`.
    pub fn loading(path: &Path) -> Self {
        Self::Loading {
            path: query_path(path),
        }
    }

    /// An error state for `path` with `message`.
    pub fn error(path: &Path, message: impl Into<String>) -> Self {
        Self::Error {
            path: query_path(path),
            message: message.into(),
        }
    }

    /// The path this state belongs to.
    pub fn path(&self) -> &Path {
        match self {
            Self::Loading { path } | Self::Error { path, .. } => path,
            Self::Ready(facts) => &facts.path,
        }
    }

    /// The facts when the state is `Ready`.
    pub fn ready(&self) -> Option<&RepoFacts> {
        match self {
            Self::Ready(facts) => Some(facts.as_ref()),
            _ => None,
        }
    }

    /// The error message when the state is `Error`.
    pub fn error_message(&self) -> Option<&str> {
        match self {
            Self::Error { message, .. } => Some(message),
            _ => None,
        }
    }

    /// Whether the state is `Loading`.
    pub fn is_loading(&self) -> bool {
        matches!(self, Self::Loading { .. })
    }
}

/// A token stamped on one probe. Only the provider's newest token is adopted.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FactsToken(u64);

/// What a caller should do after asking the provider for a path.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FactsRequest {
    /// A fresh cached reading is ready; no probe is needed.
    Ready(FactsState),
    /// Run [`probe`] for `path` off the UI thread, then pass its result to
    /// [`FactsProvider::complete`] with `token`.
    Probe {
        /// The token that decides whether the answer is still current.
        token: FactsToken,
        /// The absolute, normalized path to probe.
        path: PathBuf,
    },
}

struct CachedFacts {
    facts: RepoFacts,
    at: Instant,
}

/// The in-memory facts cache and generation guard for one panel.
///
/// One provider belongs to one facts panel. It touches no filesystem itself:
/// [`FactsProvider::request`] only updates the current state and cache, so it
/// is safe in a state transition; [`probe`] does the I/O on the background
/// executor; [`FactsProvider::complete`] adopts the answer on the UI thread.
pub struct FactsProvider {
    ttl: Duration,
    generation: u64,
    current: Option<FactsState>,
    cache: HashMap<PathBuf, CachedFacts>,
}

impl Default for FactsProvider {
    fn default() -> Self {
        Self::new()
    }
}

impl FactsProvider {
    /// A provider with the default [`CACHE_TTL`].
    pub fn new() -> Self {
        Self::with_ttl(CACHE_TTL)
    }

    /// A provider with a bounded staleness window of `ttl`.
    pub fn with_ttl(ttl: Duration) -> Self {
        Self {
            ttl,
            generation: 0,
            current: None,
            cache: HashMap::new(),
        }
    }

    /// The staleness window this provider uses.
    pub fn ttl(&self) -> Duration {
        self.ttl
    }

    /// The state of the most recent request, if one was made.
    pub fn state(&self) -> Option<&FactsState> {
        self.current.as_ref()
    }

    /// Ask for the facts of `path`.
    ///
    /// The path is resolved to an absolute, lexically normalized path without
    /// touching the filesystem. Without a fresh cached reading the provider's
    /// state becomes `Loading` and a [`FactsRequest::Probe`] is returned;
    /// otherwise it becomes `Ready` from the cache. Every request advances the
    /// generation, so an earlier in-flight probe can no longer be adopted.
    pub fn request(&mut self, path: &Path) -> FactsRequest {
        self.generation = self.generation.wrapping_add(1);
        let token = FactsToken(self.generation);
        let requested = query_path(path);
        self.prune();
        if let Some(cached) = self.cache.get(&requested) {
            let state = FactsState::Ready(Box::new(cached.facts.clone()));
            self.current = Some(state.clone());
            return FactsRequest::Ready(state);
        }
        self.current = Some(FactsState::Loading {
            path: requested.clone(),
        });
        FactsRequest::Probe {
            token,
            path: requested,
        }
    }

    /// Adopt a probe result only if `token` is still the newest request and
    /// the result belongs to the requested path.
    ///
    /// Returns `true` when the result became the current state. A successful
    /// reading replaces the cached entry for its path; an error is not
    /// cached, so the next request probes again. A result for a different
    /// path is refused, as is a result whose token has been superseded.
    pub fn complete(&mut self, token: FactsToken, result: Result<RepoFacts, String>) -> bool {
        if token.0 != self.generation {
            return false;
        }
        let Some(FactsState::Loading { path }) = self.current.as_ref() else {
            return false;
        };
        let path = path.clone();
        match result {
            Ok(facts) => {
                if query_path(&facts.path) != path {
                    return false;
                }
                self.cache.insert(
                    path,
                    CachedFacts {
                        facts: facts.clone(),
                        at: Instant::now(),
                    },
                );
                self.current = Some(FactsState::Ready(Box::new(facts)));
            }
            Err(message) => {
                self.current = Some(FactsState::Error { path, message });
            }
        }
        true
    }

    /// Request and probe synchronously, then return the resulting state.
    ///
    /// This blocks while git and filesystem reads run: call it off the UI
    /// thread (or use [`FactsProvider::request`]/[`FactsProvider::complete`]
    /// with [`probe`] on the background executor).
    pub fn load(&mut self, path: &Path) -> FactsState {
        if let FactsRequest::Probe { token, path } = self.request(path) {
            let result = probe(&path);
            self.complete(token, result);
        }
        self.state().cloned().unwrap_or_else(|| FactsState::Error {
            path: query_path(path),
            message: "the facts probe did not produce a state".to_owned(),
        })
    }

    /// Drop the current state and every cached reading, invalidating any
    /// in-flight probe token.
    pub fn clear(&mut self) {
        self.generation = self.generation.wrapping_add(1);
        self.current = None;
        self.cache.clear();
    }

    fn prune(&mut self) {
        let ttl = self.ttl;
        self.cache.retain(|_, cached| cached.at.elapsed() < ttl);
    }
}

/// Probe the local repository facts for `path`.
///
/// This is read-only and blocking: local `git` children (`status`, `remote`,
/// `log`), root manifest reads and a README read. It never fetches, pulls,
/// opens a socket, runs `gh`, stages, commits, checks out or writes any file
/// or setting. A folder that is not a git repository is a successful reading
/// with `is_git: false` and the git-derived fields unavailable; its root
/// manifests and README are still read. A missing/unreadable folder or a
/// failed git probe is an `Err` whose message names what failed.
pub fn probe(path: impl AsRef<Path>) -> Result<RepoFacts, String> {
    let requested = query_path(path.as_ref());
    let display_path = store::display_path(&requested);
    let metadata = fs::metadata(&requested)
        .map_err(|error| format!("cannot read {}: {error}", display_path))?;
    if !metadata.is_dir() {
        return Err(format!("{} is not a folder", display_path));
    }

    let (is_git, root) = match Repo::open(&requested) {
        Ok(repo) => (true, Some(repo.root)),
        Err(error) if not_a_repository(&error) => {
            ensure_git_available(&display_path)?;
            (false, None)
        }
        Err(error) => {
            return Err(format!(
                "cannot probe the git repository at {}: {error}",
                display_path
            ));
        }
    };

    let scan_root = root.as_deref().unwrap_or(requested.as_path());
    let entries = root_entries(scan_root);
    let declared_manager = if entries.iter().any(|name| name == "package.json") {
        declared_package_manager(&scan_root.join("package.json"))
    } else {
        None
    };
    let language_build = infer_language_build(&entries, declared_manager.as_deref());
    let readme = read_readme(scan_root);

    let mut facts = RepoFacts {
        path: requested,
        display_path,
        is_git,
        root,
        branch: Branch::Unknown,
        working_tree: WorkingTree::Unknown,
        sync: Sync::Unknown,
        origin: None,
        language_build,
        last_commit: None,
        readme,
    };

    if let Some(root) = facts.root.clone() {
        let status_output = git_ok(
            &root,
            &[
                "status",
                "--porcelain=v2",
                "--branch",
                "--untracked-files=all",
            ],
            "read the working tree status",
        )?;
        let status_text = String::from_utf8_lossy(&status_output.stdout);
        let status = parse_status(&status_text);

        let remotes_output = git_ok(&root, &["remote"], "list the remotes")?;
        let remotes_text = String::from_utf8_lossy(&remotes_output.stdout);
        let has_remote = remotes_text.lines().any(|line| !line.trim().is_empty());
        let origin = if remotes_text.lines().any(|line| line.trim() == "origin") {
            let output = git_ok(
                &root,
                &["remote", "get-url", "origin"],
                "read the origin remote URL",
            )?;
            let url = String::from_utf8_lossy(&output.stdout).trim().to_owned();
            if url.is_empty() {
                return Err(format!(
                    "git reported an empty origin URL in {}",
                    root.display()
                ));
            }
            Some(parse_remote(&url))
        } else {
            None
        };

        let commit = if matches!(&status.branch, Branch::Unborn(_)) {
            None
        } else {
            let output = git_ok(
                &root,
                &["log", "-1", "--format=%h%x1f%ct%x1f%s"],
                "read the last commit",
            )?;
            let text = String::from_utf8_lossy(&output.stdout);
            Some(parse_last_commit(&text).ok_or_else(|| {
                format!(
                    "git reported an unreadable last commit in {}",
                    root.display()
                )
            })?)
        };

        let sync = status.sync(has_remote);
        facts.branch = status.branch;
        facts.working_tree = status.working_tree;
        facts.sync = sync;
        facts.origin = origin;
        facts.last_commit = commit;
    }

    Ok(facts)
}

/// Parse an `origin` remote URL into its host, path and `owner/repo` when it
/// has that shape.
///
/// HTTPS, scp-like SSH (`git@host:owner/repo.git`) and `ssh://` URLs all
/// parse; the credentials and port are not part of the host. A host-only URL
/// or a path that is not exactly two segments keeps its host/path and yields
/// no owner. A local path or other non-URL remote has no host and never yields
/// an owner.
pub fn parse_remote(url: &str) -> Remote {
    let raw = url.trim();
    let (host, path) = if let Some((_scheme, rest)) = raw.split_once("://") {
        let (authority, path) = rest.split_once('/').unwrap_or((rest, ""));
        (host_from_authority(authority), clean_url_path(path))
    } else if let Some((host, path)) = split_scp_like(raw) {
        (Some(host), clean_url_path(path))
    } else {
        let path = raw.trim_end_matches('/');
        (
            None,
            if path.is_empty() {
                None
            } else {
                Some(path.to_owned())
            },
        )
    };
    let owner_repo = match (&host, &path) {
        (Some(_), Some(path)) => owner_repo_from_path(path),
        _ => None,
    };
    Remote {
        url: raw.to_owned(),
        host,
        path,
        owner_repo,
    }
}

/// Parse one `git status --porcelain=v2 --branch` reading.
///
/// The parser is tolerant of unknown header lines and reports `Unknown` for
/// fields the output does not carry: an absent branch header, an unreadable
/// object id or counts without an upstream are never turned into a claim.
pub fn parse_status(status: &str) -> StatusFacts {
    let mut oid: Option<&str> = None;
    let mut head: Option<&str> = None;
    let mut upstream: Option<String> = None;
    let mut ahead_behind = None;
    let mut saw_header = false;
    let mut entries = 0usize;

    for line in status.lines() {
        if let Some(rest) = line.strip_prefix("# ") {
            if let Some(value) = rest.strip_prefix("branch.oid ") {
                oid = Some(value.trim());
                saw_header = true;
            } else if let Some(value) = rest.strip_prefix("branch.head ") {
                head = Some(value.trim());
                saw_header = true;
            } else if let Some(value) = rest.strip_prefix("branch.upstream ") {
                let name = value.trim();
                if !name.is_empty() {
                    upstream = Some(name.to_owned());
                }
            } else if let Some(value) = rest.strip_prefix("branch.ab ") {
                ahead_behind = parse_ahead_behind(value);
            }
        } else if is_status_entry(line) {
            entries += 1;
        }
    }

    let branch = match (oid, head) {
        (Some("(initial)"), Some(name)) if is_branch_name(name) => Branch::Unborn(name.to_owned()),
        (Some(id), Some("(detached)")) if is_object_id(id) => Branch::Detached {
            commit: short_hash(id),
        },
        (_, Some(name)) if is_branch_name(name) => Branch::Named(name.to_owned()),
        _ => Branch::Unknown,
    };

    let working_tree = if saw_header || entries > 0 {
        if entries == 0 {
            WorkingTree::Clean
        } else {
            WorkingTree::Uncommitted(entries)
        }
    } else {
        WorkingTree::Unknown
    };

    StatusFacts {
        branch,
        working_tree,
        upstream,
        ahead_behind,
    }
}

/// Parse one line of `git log -1 --format=%h%x1f%ct%x1f%s` output.
///
/// The format's three fields are the short hash, the commit time in Unix
/// seconds and the subject. A missing or malformed line is `None`, never a
/// fabricated commit.
pub fn parse_last_commit(log: &str) -> Option<LastCommit> {
    let line = log.lines().next()?;
    let mut fields = line.splitn(3, '\x1f');
    let short_hash = fields.next()?.trim();
    let seconds = fields.next()?.trim().parse::<i64>().ok()?;
    let subject = fields.next()?.trim_end_matches('\r');
    if short_hash.is_empty() {
        return None;
    }
    Some(LastCommit {
        short_hash: short_hash.to_owned(),
        subject: subject.to_owned(),
        time: system_time(seconds),
    })
}

/// Infer language and build from root file names.
///
/// The markers are the ones the repository-facts contract lists: `Cargo.toml`,
/// `CMakeLists.txt`, `package.json`, `go.mod`, `*.csproj`/`*.sln` and
/// `build.gradle*`. Several markers are resolved in that order. A repository
/// with none of them yields `None` rather than a guess. `package.json` is
/// `JavaScript/TypeScript`; its build is the package manager the root
/// lockfiles and `package.json`'s `packageManager` field agree on, or `None`
/// when they do not determine one.
pub fn infer_language_build(
    entries: &[String],
    declared_package_manager: Option<&str>,
) -> Option<LanguageBuild> {
    let has = |name: &str| entries.iter().any(|entry| entry == name);
    let pair = |language: &str, build: &str| LanguageBuild {
        language: language.to_owned(),
        build: Some(build.to_owned()),
    };

    if has("Cargo.toml") {
        return Some(pair("Rust", "Cargo"));
    }
    if has("CMakeLists.txt") {
        return Some(pair("C++", "CMake"));
    }
    if has("package.json") {
        return Some(LanguageBuild {
            language: "JavaScript/TypeScript".to_owned(),
            build: package_manager(entries, declared_package_manager).map(str::to_owned),
        });
    }
    if has("go.mod") {
        return Some(pair("Go", "go"));
    }
    if entries.iter().any(|entry| is_msbuild(entry)) {
        return Some(pair("C#", "MSBuild"));
    }
    if entries.iter().any(|entry| is_gradle(entry)) {
        return Some(pair("Java/Kotlin", "Gradle"));
    }
    None
}

/// Resolve a requested path against the process directory and lexically
/// normalize it (without touching the filesystem).
fn query_path(path: &Path) -> PathBuf {
    let absolute = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir()
            .map(|cwd| cwd.join(path))
            .unwrap_or_else(|_| path.to_path_buf())
    };
    normalize(&absolute)
}

fn normalize(path: &Path) -> PathBuf {
    let mut normalized = PathBuf::new();
    for component in path.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir => {
                if normalized.file_name().is_some() {
                    normalized.pop();
                }
            }
            Component::Prefix(_) | Component::RootDir | Component::Normal(_) => {
                normalized.push(component.as_os_str());
            }
        }
    }
    normalized
}

/// The files (not directories) directly under `root`, by name, in no
/// particular order.
fn root_entries(root: &Path) -> Vec<String> {
    let Ok(entries) = fs::read_dir(root) else {
        return Vec::new();
    };
    entries
        .flatten()
        .filter(|entry| entry.path().is_file())
        .filter_map(|entry| entry.file_name().into_string().ok())
        .collect()
}

fn is_msbuild(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    lower.ends_with(".csproj") || lower.ends_with(".sln")
}

fn is_gradle(name: &str) -> bool {
    name.starts_with("build.gradle")
}

/// The package manager the lockfiles and the declared `packageManager` agree
/// on, or `None` when none is named or the evidence conflicts.
fn package_manager(
    entries: &[String],
    declared_package_manager: Option<&str>,
) -> Option<&'static str> {
    let mut found: Option<&'static str> = None;
    let mut add = |manager: &'static str| -> bool {
        match found {
            Some(existing) => existing == manager,
            None => {
                found = Some(manager);
                true
            }
        }
    };
    for entry in entries {
        let manager = match entry.as_str() {
            "package-lock.json" | "npm-shrinkwrap.json" => "npm",
            "pnpm-lock.yaml" => "pnpm",
            "yarn.lock" => "yarn",
            _ => continue,
        };
        if !add(manager) {
            return None;
        }
    }
    if let Some(declared) = declared_package_manager {
        let declared = declared.split('@').next().unwrap_or("").trim();
        let manager = match declared {
            "npm" => "npm",
            "pnpm" => "pnpm",
            "yarn" => "yarn",
            // A manager this contract does not report does not determine one.
            _ => return found,
        };
        if !add(manager) {
            return None;
        }
    }
    found
}

fn declared_package_manager(path: &Path) -> Option<String> {
    let bytes = fs::read(path).ok()?;
    let value: Value = serde_json::from_slice(&bytes).ok()?;
    let declared = value.get("packageManager")?.as_str()?.trim();
    let name = declared.split('@').next().unwrap_or("").trim();
    if name.is_empty() {
        None
    } else {
        Some(name.to_owned())
    }
}

fn read_readme(root: &Path) -> Readme {
    let Some(name) = README_CANDIDATES
        .iter()
        .copied()
        .find(|name| root.join(name).is_file())
    else {
        return Readme::Missing;
    };
    let relative = PathBuf::from(name);
    let path = root.join(name);
    let metadata = match fs::metadata(&path) {
        Ok(metadata) => metadata,
        Err(error) => {
            return Readme::Unavailable {
                path: relative,
                problem: ReadmeProblem::Unreadable(error.to_string()),
            };
        }
    };
    if metadata.len() > README_MAX_BYTES {
        return Readme::Unavailable {
            path: relative,
            problem: ReadmeProblem::TooLarge {
                bytes: metadata.len(),
                limit: README_MAX_BYTES,
            },
        };
    }
    match fs::read(&path) {
        Ok(bytes) => readme_from_bytes(relative, &bytes, README_MAX_BYTES),
        Err(error) => Readme::Unavailable {
            path: relative,
            problem: ReadmeProblem::Unreadable(error.to_string()),
        },
    }
}

fn readme_from_bytes(path: PathBuf, bytes: &[u8], limit: u64) -> Readme {
    if bytes.len() as u64 > limit {
        return Readme::Unavailable {
            path,
            problem: ReadmeProblem::TooLarge {
                bytes: bytes.len() as u64,
                limit,
            },
        };
    }
    match std::str::from_utf8(bytes) {
        Ok(text) => Readme::Ready {
            path,
            text: text.to_owned(),
        },
        Err(_) => Readme::Unavailable {
            path,
            problem: ReadmeProblem::NotUtf8,
        },
    }
}

fn is_branch_name(name: &str) -> bool {
    !name.is_empty() && name != "(detached)" && name != "(initial)"
}

fn is_object_id(id: &str) -> bool {
    !id.is_empty() && id != "(initial)" && id.chars().all(|character| character.is_ascii_hexdigit())
}

fn short_hash(id: &str) -> String {
    id.chars().take(7).collect()
}

fn is_status_entry(line: &str) -> bool {
    let mut characters = line.chars();
    matches!(characters.next(), Some('1' | '2' | 'u' | '?' | '!')) && characters.next() == Some(' ')
}

fn parse_ahead_behind(value: &str) -> Option<(u32, u32)> {
    let mut fields = value.split_whitespace();
    let ahead = fields.next()?.strip_prefix('+')?.parse::<u32>().ok()?;
    let behind = fields.next()?.strip_prefix('-')?.parse::<u32>().ok()?;
    Some((ahead, behind))
}

fn system_time(seconds: i64) -> SystemTime {
    if let Ok(seconds) = u64::try_from(seconds) {
        UNIX_EPOCH
            .checked_add(Duration::from_secs(seconds))
            .unwrap_or(UNIX_EPOCH)
    } else {
        UNIX_EPOCH
            .checked_sub(Duration::from_secs(seconds.unsigned_abs()))
            .unwrap_or(UNIX_EPOCH)
    }
}

fn host_from_authority(authority: &str) -> Option<String> {
    let hostport = authority
        .rsplit_once('@')
        .map_or(authority, |(_, host)| host);
    let host = if hostport.starts_with('[') {
        match hostport.split_once(']') {
            Some((inside, _)) => format!("{inside}]"),
            None => hostport.to_owned(),
        }
    } else {
        hostport.split(':').next().unwrap_or(hostport).to_owned()
    };
    let host = host.trim();
    if host.is_empty() {
        None
    } else {
        Some(host.to_owned())
    }
}

/// Split an scp-like `[user@]host:path` remote.
fn split_scp_like(raw: &str) -> Option<(String, &str)> {
    let colon = raw.find(':')?;
    if raw.find('/').is_some_and(|slash| slash < colon) {
        return None;
    }
    let (authority, path) = raw.split_once(':')?;
    let host = authority
        .rsplit_once('@')
        .map_or(authority, |(_, host)| host);
    if host.is_empty() {
        return None;
    }
    // A Windows drive path is not a remote.
    if host.len() == 1
        && host
            .chars()
            .all(|character| character.is_ascii_alphabetic())
        && (path.starts_with('/') || path.starts_with('\\') || raw.contains('\\'))
    {
        return None;
    }
    Some((host.to_owned(), path))
}

fn clean_url_path(path: &str) -> Option<String> {
    let path = path.trim_matches('/');
    let path = path.strip_suffix(".git").unwrap_or(path);
    let path = path.trim_end_matches('/');
    if path.is_empty() {
        None
    } else {
        Some(path.to_owned())
    }
}

fn owner_repo_from_path(path: &str) -> Option<OwnerRepo> {
    let mut segments = path.split('/');
    let owner = segments.next()?;
    let repo = segments.next()?;
    if segments.next().is_some() || owner.is_empty() || repo.is_empty() {
        return None;
    }
    Some(OwnerRepo {
        owner: owner.to_owned(),
        repo: repo.to_owned(),
    })
}

/// Whether `Repo::open`'s error is its "not a git repository" answer rather
/// than a failure to run git.
fn not_a_repository(error: &CoreError) -> bool {
    matches!(error, CoreError::Run(message) if message.ends_with("is not a git repository"))
}

/// `Repo::open` reports a missing git binary with the same words as a folder
/// that is not a checkout, so ask git whether it runs at all before accepting
/// a non-git reading.
fn ensure_git_available(display_path: &str) -> Result<(), String> {
    let output = git_command()
        .arg("--version")
        .output()
        .map_err(|error| format!("could not run git for {display_path}: {error}"))?;
    if output.status.success() {
        Ok(())
    } else {
        Err(format!(
            "could not run git for {display_path}: {}",
            git_reason(&output)
        ))
    }
}

fn git_ok(root: &Path, args: &[&str], action: &str) -> Result<Output, String> {
    let output = git(root, args)?;
    if output.status.success() {
        Ok(output)
    } else {
        Err(format!(
            "git could not {action} in {}: {}",
            root.display(),
            git_reason(&output)
        ))
    }
}

fn git(root: &Path, args: &[&str]) -> Result<Output, String> {
    git_command()
        .arg("-C")
        .arg(root)
        .arg("--no-optional-locks")
        .args(args)
        .output()
        .map_err(|error| format!("could not run git in {}: {error}", root.display()))
}

fn git_command() -> Command {
    let mut command = Command::new("git");
    command
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_OPTIONAL_LOCKS", "0")
        .stdin(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt as _;
        // A GUI that spawns a console binary flashes a console.
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        command.creation_flags(CREATE_NO_WINDOW);
    }
    command
}

/// The last non-empty stderr line of a failed git invocation.
fn git_reason(output: &Output) -> String {
    let stderr = String::from_utf8_lossy(&output.stderr);
    stderr
        .lines()
        .map(str::trim)
        .rfind(|line| !line.is_empty())
        .unwrap_or("git failed")
        .to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn names(entries: &[&str]) -> Vec<String> {
        entries.iter().map(|entry| (*entry).to_owned()).collect()
    }

    fn language(entries: &[&str], declared: Option<&str>) -> Option<LanguageBuild> {
        infer_language_build(&names(entries), declared)
    }

    fn status_facts(upstream: Option<&str>, ahead_behind: Option<(u32, u32)>) -> StatusFacts {
        StatusFacts {
            branch: Branch::Named("main".to_owned()),
            working_tree: WorkingTree::Clean,
            upstream: upstream.map(str::to_owned),
            ahead_behind,
        }
    }

    #[test]
    fn https_and_ssh_remotes_parse_host_path_and_owner_repo() {
        let cases = [
            (
                "https://github.com/acme/widget.git",
                "github.com",
                "acme/widget",
                "acme",
                "widget",
            ),
            (
                "https://github.com/acme/widget",
                "github.com",
                "acme/widget",
                "acme",
                "widget",
            ),
            (
                "https://github.com/acme/widget/",
                "github.com",
                "acme/widget",
                "acme",
                "widget",
            ),
            (
                "https://user:token@github.com/acme/widget.git",
                "github.com",
                "acme/widget",
                "acme",
                "widget",
            ),
            (
                "git@github.com:acme/widget.git",
                "github.com",
                "acme/widget",
                "acme",
                "widget",
            ),
            (
                "ssh://git@github.com/acme/widget.git",
                "github.com",
                "acme/widget",
                "acme",
                "widget",
            ),
            (
                "ssh://git@github.com:22/acme/widget.git",
                "github.com",
                "acme/widget",
                "acme",
                "widget",
            ),
        ];
        for (url, host, path, owner, repo) in cases {
            let remote = parse_remote(url);
            assert_eq!(remote.url, url);
            assert_eq!(remote.host.as_deref(), Some(host), "{url}");
            assert_eq!(remote.path.as_deref(), Some(path), "{url}");
            assert_eq!(remote.owner(), Some(owner), "{url}");
            assert_eq!(remote.repo(), Some(repo), "{url}");
            assert_eq!(
                remote.owner_repo.as_ref().map(|value| value.owner.as_str()),
                Some(owner)
            );
        }
    }

    #[test]
    fn a_host_only_or_non_owner_remote_reports_no_owner() {
        let host_only = parse_remote("https://github.com");
        assert_eq!(host_only.host.as_deref(), Some("github.com"));
        assert_eq!(host_only.path, None);
        assert_eq!(host_only.owner_repo, None);

        let one_segment = parse_remote("https://github.com/acme");
        assert_eq!(one_segment.host.as_deref(), Some("github.com"));
        assert_eq!(one_segment.path.as_deref(), Some("acme"));
        assert_eq!(one_segment.owner_repo, None);

        let nested = parse_remote("https://gitlab.com/group/sub/project.git");
        assert_eq!(nested.host.as_deref(), Some("gitlab.com"));
        assert_eq!(nested.path.as_deref(), Some("group/sub/project"));
        assert_eq!(nested.owner_repo, None);

        let local = parse_remote("/srv/git/widget.git");
        assert_eq!(local.host, None);
        assert_eq!(local.path.as_deref(), Some("/srv/git/widget.git"));
        assert_eq!(local.owner_repo, None);

        let empty = parse_remote("");
        assert_eq!(empty.url, "");
        assert_eq!(empty.host, None);
        assert_eq!(empty.path, None);
        assert_eq!(empty.owner_repo, None);
    }

    #[test]
    fn status_parses_named_detached_and_unborn_heads() {
        let named = parse_status(
            "# branch.oid 0123456789abcdef0123456789abcdef01234567\n# branch.head main\n",
        );
        assert_eq!(named.branch, Branch::Named("main".to_owned()));
        assert_eq!(named.working_tree, WorkingTree::Clean);
        assert_eq!(named.upstream, None);
        assert_eq!(named.ahead_behind, None);

        let detached = parse_status(
            "# branch.oid abcdef1234567890abcdef1234567890abcdef12\n# branch.head (detached)\n",
        );
        assert_eq!(
            detached.branch,
            Branch::Detached {
                commit: "abcdef1".to_owned()
            }
        );

        let unborn = parse_status("# branch.oid (initial)\n# branch.head main\n? README.md\n");
        assert_eq!(unborn.branch, Branch::Unborn("main".to_owned()));
        assert_eq!(unborn.working_tree, WorkingTree::Uncommitted(1));
        assert_eq!(unborn.upstream, None);
    }

    #[test]
    fn status_counts_every_uncommitted_entry_and_reads_tracking_counts() {
        let dirty = parse_status(
            "# branch.oid 0123456789abcdef0123456789abcdef01234567\n\
             # branch.head feature/x\n\
             # branch.upstream origin/feature/x\n\
             # branch.ab +2 -3\n\
             1 .M N... 100644 100644 100644 1111111111111111111111111111111111111111 1111111111111111111111111111111111111111 a.txt\n\
             ? new.txt\n\
             2 R. N... 100644 100644 100644 2222222222222222222222222222222222222222 2222222222222222222222222222222222222222 R100 new-name.txt\told-name.txt\n",
        );
        assert_eq!(dirty.branch, Branch::Named("feature/x".to_owned()));
        assert_eq!(dirty.working_tree, WorkingTree::Uncommitted(3));
        assert_eq!(dirty.upstream.as_deref(), Some("origin/feature/x"));
        assert_eq!(dirty.ahead_behind, Some((2, 3)));
    }

    #[test]
    fn status_without_a_header_or_with_garbage_is_unknown_not_clean() {
        let empty = parse_status("");
        assert_eq!(empty.branch, Branch::Unknown);
        assert_eq!(empty.working_tree, WorkingTree::Unknown);

        let garbage = parse_status("not a status\n");
        assert_eq!(garbage.branch, Branch::Unknown);
        assert_eq!(garbage.working_tree, WorkingTree::Unknown);

        let entries_only = parse_status("? orphan.txt\n");
        assert_eq!(entries_only.branch, Branch::Unknown);
        assert_eq!(entries_only.working_tree, WorkingTree::Uncommitted(1));
    }

    #[test]
    fn sync_reports_counts_and_never_assumes_an_upstream() {
        assert_eq!(status_facts(None, None).sync(false), Sync::NoRemote);
        assert_eq!(status_facts(None, None).sync(true), Sync::NoUpstream);
        assert_eq!(
            status_facts(Some("origin/main"), Some((0, 0))).sync(true),
            Sync::InSync
        );
        assert_eq!(
            status_facts(Some("origin/main"), Some((2, 0))).sync(true),
            Sync::Ahead(2)
        );
        assert_eq!(
            status_facts(Some("origin/main"), Some((0, 3))).sync(true),
            Sync::Behind(3)
        );
        assert_eq!(
            status_facts(Some("origin/main"), Some((2, 3))).sync(true),
            Sync::Diverged {
                ahead: 2,
                behind: 3
            }
        );
        assert_eq!(
            status_facts(Some("origin/main"), None).sync(true),
            Sync::Unknown,
            "an upstream without counts is not in sync"
        );
    }

    #[test]
    fn language_markers_infer_the_listed_language_and_build() {
        let cargo = language(&["Cargo.toml"], None).expect("Cargo marker");
        assert_eq!(cargo.language, "Rust");
        assert_eq!(cargo.build.as_deref(), Some("Cargo"));

        let cmake = language(&["CMakeLists.txt"], None).expect("CMake marker");
        assert_eq!(cmake.language, "C++");
        assert_eq!(cmake.build.as_deref(), Some("CMake"));

        let go = language(&["go.mod"], None).expect("go marker");
        assert_eq!(go.language, "Go");
        assert_eq!(go.build.as_deref(), Some("go"));

        let msbuild = language(&["Widget.csproj"], None).expect("csproj marker");
        assert_eq!(msbuild.language, "C#");
        assert_eq!(msbuild.build.as_deref(), Some("MSBuild"));

        let solution = language(&["Widget.sln"], None).expect("sln marker");
        assert_eq!(solution.language, "C#");
        assert_eq!(solution.build.as_deref(), Some("MSBuild"));

        let gradle = language(&["build.gradle"], None).expect("gradle marker");
        assert_eq!(gradle.language, "Java/Kotlin");
        assert_eq!(gradle.build.as_deref(), Some("Gradle"));

        let kotlin_dsl = language(&["build.gradle.kts"], None).expect("gradle kts marker");
        assert_eq!(kotlin_dsl.language, "Java/Kotlin");
        assert_eq!(kotlin_dsl.build.as_deref(), Some("Gradle"));

        assert_eq!(language(&["notes.txt", "Makefile"], None), None);
        assert_eq!(language(&[], None), None);
    }

    #[test]
    fn package_json_language_is_known_and_its_build_only_when_determinable() {
        let plain = language(&["package.json"], None).expect("package.json marker");
        assert_eq!(plain.language, "JavaScript/TypeScript");
        assert_eq!(plain.build, None);

        for (lockfile, expected) in [
            ("package-lock.json", "npm"),
            ("npm-shrinkwrap.json", "npm"),
            ("pnpm-lock.yaml", "pnpm"),
            ("yarn.lock", "yarn"),
        ] {
            let case = language(&["package.json", lockfile], None).expect("marker");
            assert_eq!(case.build.as_deref(), Some(expected), "{lockfile}");
        }

        let declared = language(&["package.json"], Some("yarn@4.1.0")).expect("marker");
        assert_eq!(declared.build.as_deref(), Some("yarn"));

        let agreeing =
            language(&["package.json", "yarn.lock"], Some("yarn@4.1.0")).expect("marker");
        assert_eq!(agreeing.build.as_deref(), Some("yarn"));

        let conflicting =
            language(&["package.json", "package-lock.json"], Some("pnpm@9.0.0")).expect("marker");
        assert_eq!(
            conflicting.build, None,
            "conflicting evidence determines nothing"
        );

        let two_lockfiles =
            language(&["package.json", "package-lock.json", "yarn.lock"], None).expect("marker");
        assert_eq!(two_lockfiles.build, None);

        let unknown_manager = language(&["package.json"], Some("bun@1.0.0")).expect("marker");
        assert_eq!(unknown_manager.build, None);
    }

    #[test]
    fn earlier_markers_win_when_several_exist() {
        let cargo =
            language(&["Cargo.toml", "package.json", "CMakeLists.txt"], None).expect("marker");
        assert_eq!(cargo.language, "Rust");

        let cmake = language(&["CMakeLists.txt", "package.json"], None).expect("marker");
        assert_eq!(cmake.language, "C++");

        let npm = language(&["package.json", "go.mod"], Some("npm")).expect("marker");
        assert_eq!(npm.language, "JavaScript/TypeScript");
    }

    #[test]
    fn a_last_commit_line_parses_hash_time_and_subject() {
        let commit = parse_last_commit("abc1234\x1f1700000000\x1fFix the login\n").expect("parses");
        assert_eq!(commit.short_hash, "abc1234");
        assert_eq!(commit.subject, "Fix the login");
        assert_eq!(commit.time, UNIX_EPOCH + Duration::from_secs(1_700_000_000));

        let empty_subject = parse_last_commit("abc1234\x1f0\x1f").expect("empty subject is real");
        assert_eq!(empty_subject.subject, "");

        assert_eq!(parse_last_commit(""), None);
        assert_eq!(parse_last_commit("abc1234\n"), None);
        assert_eq!(
            parse_last_commit("abc1234\x1fnot-a-time\x1fsubject\n"),
            None
        );
        assert_eq!(parse_last_commit("\x1f1700000000\x1fsubject\n"), None);
    }

    #[test]
    fn readme_text_respects_the_cap_and_utf8() {
        let path = PathBuf::from("README.md");
        assert_eq!(
            readme_from_bytes(path.clone(), b"1234", 4),
            Readme::Ready {
                path: path.clone(),
                text: "1234".to_owned()
            }
        );
        assert_eq!(
            readme_from_bytes(path.clone(), b"12345", 4),
            Readme::Unavailable {
                path: path.clone(),
                problem: ReadmeProblem::TooLarge { bytes: 5, limit: 4 }
            }
        );
        assert_eq!(
            readme_from_bytes(path.clone(), &[0xff, 0xfe], 16),
            Readme::Unavailable {
                path: path.clone(),
                problem: ReadmeProblem::NotUtf8
            }
        );
    }

    #[test]
    fn readme_candidates_are_in_the_specified_order() {
        assert_eq!(
            README_CANDIDATES,
            [
                "README.md",
                "readme.md",
                "Readme.md",
                "README.markdown",
                "README"
            ]
        );
    }

    #[test]
    fn query_paths_are_absolute_and_lexically_normalized() {
        let base = std::env::temp_dir().join("warpflow-repo-facts-unit");
        let messy = base.join("a").join("..").join("b").join(".");
        let query = query_path(&messy);
        assert!(query.is_absolute());
        assert_eq!(query, query_path(&base.join("b")));
        assert_eq!(query_path(Path::new("/")).file_name(), None);
    }
}
