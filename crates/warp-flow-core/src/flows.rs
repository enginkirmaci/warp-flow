//! A repository's set of flows: identity, discovery, resolution and creation.
//!
//! A repository keeps its flows in `.flow/` ([`crate::layout`], ADR-0028):
//!
//! ```text
//! <repo>/.flow/workflow.toml   the legacy slot: the default flow, and the
//!                              first flow of a repository with none
//! <repo>/.flow/<id>.toml       an additional named flow
//! <repo>/.flow/agents/<id>.toml one flow's agent isolation policy
//! ```
//!
//! The legacy flow's identity is the `Workflow.name` inside it; a named flow's
//! id is its file stem and must equal its `Workflow.name`. Named ids are
//! file-safe (`[a-z][a-z0-9-]{0,47}`), `workflow` is reserved for the legacy
//! slot, and every identity in the set — legacy and named together — must be
//! unique. `Workflow` schema 3 is unchanged: a flow is still one TOML file with
//! its own revision, and a run still pins a copy at
//! `<issue>/workflow.toml` (ADR-0010).
//!
//! This module owns every policy decision about the flow set. Callers read a
//! [`FlowSet`] or ask for a [`ResolvedFlow`]; nothing here renders a page or
//! reads a pinned issue copy. `prepare` consumes these rules for an unpinned
//! run, while an existing pin always wins (Task 02).
//!
//! Creation is create-if-absent: a new flow is validated first, written at
//! revision 1, and its path is claimed with a hard link from a fully-written
//! temporary file so two concurrent creators can never overwrite each other.
//! Edits keep using [`Workflow::save`] and its append/stale-revision rules.
//!
//! A flow may have an agent isolation policy under `.flow/agents/`, owned by
//! [`crate::isolation`]. Discovery attaches a policy to the flow it names when
//! the policy is valid for that flow's steps. A policy problem is a note on
//! the flow (`FlowEntry::policy_problem`) or a repository note
//! (`FlowSet::policy_problems`), never a reason the flow itself stops
//! resolving; `.flow/agents/` is a subdirectory, so it is never read as a
//! flow.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use crate::graph::Workflow;
use crate::isolation::{Policy, is_valid_agent_id};
use crate::{Error, Result, layout};

/// The id reserved for the legacy `.flow/workflow.toml` slot.
pub const RESERVED_ID: &str = "workflow";

/// The longest named flow id, in bytes.
pub const MAX_ID_LEN: usize = 48;

/// Which slot in a repository's `.flow/` folder a flow occupies.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum FlowRef {
    /// The legacy `<repo>/.flow/workflow.toml` slot: the default flow, and the
    /// first flow of a repository that has none.
    Legacy,
    /// An additional `<repo>/.flow/<id>.toml` file; the id is a validated flow
    /// id and equals the flow's `Workflow.name`.
    Named(String),
}

impl FlowRef {
    /// Whether this is the legacy slot.
    pub fn is_legacy(&self) -> bool {
        matches!(self, Self::Legacy)
    }

    /// The file id of a named flow, or `None` for the legacy slot.
    pub fn named_id(&self) -> Option<&str> {
        match self {
            Self::Legacy => None,
            Self::Named(id) => Some(id),
        }
    }

    /// Whether `name` is the reserved legacy slot name.
    pub fn is_reserved(name: &str) -> bool {
        name == RESERVED_ID
    }
}

/// The path of a flow in a repository.
///
/// This is the one place a caller turns a [`FlowRef`] into a file path; a view
/// never builds `.flow` paths itself.
pub fn flow_path(repo_root: impl AsRef<Path>, flow: &FlowRef) -> PathBuf {
    match flow {
        FlowRef::Legacy => layout::workflow_file(repo_root),
        FlowRef::Named(id) => layout::named_flow_file(repo_root, id),
    }
}

/// Whether `id` is a valid named flow id.
///
/// A valid id is one to 48 characters, starts with a lowercase ASCII letter,
/// and continues with lowercase ASCII letters, digits or hyphens
/// (`[a-z][a-z0-9-]{0,47}`). `workflow` is reserved for the legacy slot and is
/// not a valid named id.
pub fn is_valid_id(id: &str) -> bool {
    let mut characters = id.chars();
    let Some(first) = characters.next() else {
        return false;
    };
    first.is_ascii_lowercase()
        && id.len() <= MAX_ID_LEN
        && id != RESERVED_ID
        && characters.all(|character| {
            character.is_ascii_lowercase() || character.is_ascii_digit() || character == '-'
        })
}

/// Check that `id` is a valid named flow id, or say why it is not.
///
/// # Errors
///
/// Returns [`Error::Flow`] naming the id and the rule it breaks.
pub fn validate_id(id: &str) -> Result<()> {
    if id.is_empty() {
        return Err(Error::Flow(
            "a flow id cannot be empty; use a lowercase letter followed by lowercase letters, \
             digits or hyphens"
                .to_owned(),
        ));
    }
    if id == RESERVED_ID {
        return Err(Error::Flow(format!(
            "`{RESERVED_ID}` is reserved for the legacy `.flow/workflow.toml` slot; choose another \
             flow id"
        )));
    }
    if id.len() > MAX_ID_LEN {
        return Err(Error::Flow(format!(
            "flow id `{id}` is {} characters; an id may be at most {MAX_ID_LEN} characters",
            id.chars().count()
        )));
    }
    let Some(first) = id.chars().next() else {
        return Ok(());
    };
    if !first.is_ascii_lowercase() {
        return Err(Error::Flow(format!(
            "flow id `{id}` must start with a lowercase ASCII letter"
        )));
    }
    if let Some(bad) = id.chars().skip(1).find(|character| {
        !(character.is_ascii_lowercase() || character.is_ascii_digit() || *character == '-')
    }) {
        return Err(Error::Flow(format!(
            "flow id `{id}` contains `{bad}`; use only lowercase ASCII letters, digits and \
             hyphens"
        )));
    }
    Ok(())
}

/// One discovered flow slot in a repository, valid or broken.
#[derive(Debug, Clone)]
pub struct FlowEntry {
    /// The slot this flow occupies: the legacy file or a named file.
    pub source: FlowRef,
    /// The flow's identity: its file id for a named flow, or its embedded
    /// `Workflow.name` for the legacy flow. `None` only for an unreadable
    /// legacy file, whose identity cannot be known.
    pub id: Option<String>,
    /// The flow file's path.
    pub path: PathBuf,
    /// The revision the file records, when its TOML was readable.
    pub revision: Option<u32>,
    /// The validated graph, present only when the flow has no problem.
    pub workflow: Option<Workflow>,
    /// The agent policy committed for this flow, present when one exists and
    /// matches the flow's steps.
    pub policy: Option<Policy>,
    /// Why this flow's agent policy cannot be used, or `None` when it is fine
    /// or absent. A policy problem is a note, not a reason the flow cannot run.
    pub policy_problem: Option<String>,
    /// Why the flow cannot be used, or `None` when it is valid.
    pub problem: Option<String>,
}

impl FlowEntry {
    /// Whether the file parsed, validated and carries the identity its slot
    /// requires.
    pub fn is_valid(&self) -> bool {
        self.problem.is_none()
    }

    /// A human label for this entry: its identity, or the legacy file name
    /// when the identity could not be read.
    pub fn label(&self) -> String {
        match &self.id {
            Some(id) => id.clone(),
            None => format!("{} (unreadable)", layout::file_name(&self.path)),
        }
    }
}

/// Every flow file a repository has, valid or broken.
///
/// Discovery reads `.flow/workflow.toml` and `.flow/<valid-id>.toml` files
/// only; unrelated files and subdirectories are ignored. A broken flow is an
/// entry with a [`FlowEntry::problem`], never hidden; duplicate identities are
/// refused when the set is discovered. `.flow/agents/*.toml` policies are
/// attached to the flow they name; a policy problem is a note on the flow or
/// on the set, never a reason discovery fails.
#[derive(Debug, Clone)]
pub struct FlowSet {
    repo_root: PathBuf,
    entries: Vec<FlowEntry>,
    policy_problems: Vec<String>,
}

impl FlowSet {
    /// Read the flow set of `repo_root`.
    ///
    /// A repository without a `.flow/` folder has an empty set. The legacy
    /// slot is listed first, then named flows in id order. Each flow's
    /// `.flow/agents/*.toml` policy is read and checked against its steps; a
    /// policy problem is recorded as a note, not returned as an error.
    ///
    /// # Errors
    ///
    /// Returns [`Error::Io`] when `.flow/` or `.flow/agents/` exists but
    /// cannot be read, and [`Error::Flow`] when two flows claim the same
    /// identity.
    pub fn discover(repo_root: impl AsRef<Path>) -> Result<Self> {
        let repo_root = repo_root.as_ref();
        let folder = layout::dir(repo_root);
        let read = match fs::read_dir(&folder) {
            Ok(read) => read,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                return Ok(Self {
                    repo_root: repo_root.to_path_buf(),
                    entries: Vec::new(),
                    policy_problems: Vec::new(),
                });
            }
            Err(error) => return Err(Error::io(&folder, error)),
        };

        let mut entries = Vec::new();
        for item in read {
            let item = item.map_err(|error| Error::io(&folder, error))?;
            let path = item.path();
            let Some(name) = item.file_name().to_str().map(str::to_owned) else {
                continue;
            };
            // A subdirectory is never a flow, even when it is named *.toml.
            // A symlink or a dangling link is left to the read below, so an
            // unreadable flow is reported instead of silently skipped.
            if path.is_dir() {
                continue;
            }
            if name == layout::WORKFLOW_FILE {
                entries.push(read_entry(FlowRef::Legacy, path));
            } else if let Some(id) = name.strip_suffix(".toml")
                && is_valid_id(id)
            {
                entries.push(read_entry(FlowRef::Named(id.to_owned()), path));
            }
        }
        entries.sort_by(|left, right| left.source.cmp(&right.source));
        check_unique(&entries)?;
        let mut set = Self {
            repo_root: repo_root.to_path_buf(),
            entries,
            policy_problems: Vec::new(),
        };
        set.attach_policies()?;
        Ok(set)
    }

    /// The repository this set was discovered in.
    pub fn repo_root(&self) -> &Path {
        &self.repo_root
    }

    /// The discovered flows, legacy first and then named ids in order.
    pub fn entries(&self) -> &[FlowEntry] {
        &self.entries
    }

    /// Whether the repository has no flow files at all.
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Repository-level policy notes: a policy file that could not be read or
    /// parsed, or one naming a flow this repository does not have.
    ///
    /// A policy problem that belongs to a flow is on
    /// [`FlowEntry::policy_problem`] instead.
    pub fn policy_problems(&self) -> &[String] {
        &self.policy_problems
    }

    /// The legacy slot's entry, when `.flow/workflow.toml` exists.
    pub fn legacy(&self) -> Option<&FlowEntry> {
        self.entries.iter().find(|entry| entry.source.is_legacy())
    }

    /// The entry with identity `id`, valid or broken.
    pub fn flow(&self, id: &str) -> Option<&FlowEntry> {
        self.entries
            .iter()
            .find(|entry| entry.id.as_deref() == Some(id))
    }

    /// Resolve `selection` when given, else the default flow.
    ///
    /// An explicit selection is resolved by flow identity first, so it can
    /// name the legacy flow or a named one. Without a selection the legacy
    /// flow is the default; else a sole flow is used; else multiple named
    /// flows are an ambiguity error. A broken chosen flow is always an error,
    /// never a reason to fall back to another.
    ///
    /// # Errors
    ///
    /// Returns [`Error::Flow`] for an unknown or ambiguous flow and for a
    /// chosen flow that has a problem.
    pub fn resolve(&self, selection: Option<&str>) -> Result<ResolvedFlow> {
        match selection {
            Some(id) => self.resolve_selected(id),
            None => self.resolve_default(),
        }
    }

    /// Resolve the default flow for an unpinned repository.
    ///
    /// The legacy flow wins when it exists; otherwise a sole flow is used;
    /// otherwise multiple named flows are refused with their names in the
    /// error. A broken default is an error.
    ///
    /// # Errors
    ///
    /// Returns [`Error::Flow`] when the repository has no flow, when the
    /// choice is ambiguous, or when the chosen flow has a problem.
    pub fn resolve_default(&self) -> Result<ResolvedFlow> {
        if let Some(legacy) = self.legacy() {
            return self.resolve_entry(legacy);
        }
        let folder = layout::dir(&self.repo_root);
        match self.entries.as_slice() {
            [] => Err(Error::Flow(format!(
                "the repository has no flow files in {}; add a flow first",
                folder.display()
            ))),
            [only] => self.resolve_entry(only),
            _ => Err(Error::Flow(format!(
                "multiple flows exist in {} and none is the legacy default; choose a flow \
                 explicitly: {}",
                folder.display(),
                self.available()
            ))),
        }
    }

    /// Resolve an explicit selection by flow identity.
    ///
    /// The selection may name the legacy flow by its embedded `Workflow.name`
    /// or a named flow by its id. A broken selected flow is an error, even
    /// when the legacy default would otherwise be usable.
    ///
    /// # Errors
    ///
    /// Returns [`Error::Flow`] when no flow has that identity or when the
    /// selected flow has a problem.
    pub fn resolve_selected(&self, selection: &str) -> Result<ResolvedFlow> {
        let Some(entry) = self.flow(selection) else {
            return Err(Error::Flow(format!(
                "no flow named `{selection}` in {}; available flows: {}",
                layout::dir(&self.repo_root).display(),
                self.available()
            )));
        };
        self.resolve_entry(entry)
    }

    /// The identities available for an error or an ambiguity message.
    fn available(&self) -> String {
        if self.entries.is_empty() {
            "none".to_owned()
        } else {
            self.entries
                .iter()
                .map(FlowEntry::label)
                .collect::<Vec<_>>()
                .join(", ")
        }
    }

    /// Attach `.flow/agents/*.toml` policies to the flows they name.
    ///
    /// A policy file is named after its agent id. A read or parse failure or
    /// a policy naming a flow this repository does not have is a repository
    /// note ([`FlowSet::policy_problems`]); a policy that belongs to a flow
    /// but does not match its steps, or two policies claiming one flow, is a
    /// note on that flow ([`FlowEntry::policy_problem`]) and leaves the flow
    /// itself usable.
    fn attach_policies(&mut self) -> Result<()> {
        let folder = layout::agents_dir(&self.repo_root);
        let read = match fs::read_dir(&folder) {
            Ok(read) => read,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
            Err(error) if error.kind() == std::io::ErrorKind::NotADirectory => {
                self.policy_problems.push(format!(
                    "{} is not a directory; agent policies are ignored",
                    folder.display()
                ));
                return Ok(());
            }
            Err(error) => return Err(Error::io(&folder, error)),
        };

        let mut files: Vec<(PathBuf, Policy)> = Vec::new();
        for item in read {
            let item = item.map_err(|error| Error::io(&folder, error))?;
            let path = item.path();
            if path.is_dir() {
                continue;
            }
            let Some(name) = path.file_name().and_then(|name| name.to_str()) else {
                continue;
            };
            if !name.ends_with(".toml") {
                continue;
            }
            let text = match fs::read_to_string(&path) {
                Ok(text) => text,
                Err(error) => {
                    self.policy_problems.push(format!(
                        "agent policy at {}: cannot read the policy file: {error}",
                        path.display()
                    ));
                    continue;
                }
            };
            let policy = match Policy::parse(&text) {
                Ok(policy) => policy,
                Err(error) => {
                    self.policy_problems.push(format!(
                        "agent policy at {}: {}",
                        path.display(),
                        policy_reason(error)
                    ));
                    continue;
                }
            };
            files.push((path, policy));
        }
        files.sort_by(|left, right| left.0.cmp(&right.0));

        let mut by_flow: BTreeMap<String, Vec<(PathBuf, Policy)>> = BTreeMap::new();
        for (path, policy) in files {
            by_flow
                .entry(policy.flow.clone())
                .or_default()
                .push((path, policy));
        }
        for (flow_id, mut candidates) in by_flow {
            let Some(index) = self
                .entries
                .iter()
                .position(|entry| entry.id.as_deref() == Some(flow_id.as_str()))
            else {
                for (path, _) in &candidates {
                    self.policy_problems.push(format!(
                        "agent policy at {} names flow `{flow_id}`, which this repository does not \
                         have",
                        path.display()
                    ));
                }
                continue;
            };
            if candidates.len() > 1 {
                let paths: Vec<String> = candidates
                    .iter()
                    .map(|(path, _)| path.display().to_string())
                    .collect();
                self.entries[index].policy_problem = Some(format!(
                    "two agent policies claim flow `{flow_id}`: {}; keep one",
                    paths.join(" and ")
                ));
                continue;
            }
            let (path, policy) = candidates.pop().expect("one candidate");
            let stem = path.file_stem().and_then(|stem| stem.to_str());
            if stem != Some(policy.agent.as_str()) {
                self.entries[index].policy_problem = Some(format!(
                    "agent policy at {} has the wrong file name; it must be `<agent-id>.toml` \
                     for agent `{}`",
                    path.display(),
                    policy.agent
                ));
                continue;
            }
            if !is_valid_agent_id(&policy.agent) {
                self.entries[index].policy_problem = Some(format!(
                    "agent policy at {} names `{}`, which is not a valid agent id",
                    path.display(),
                    policy.agent
                ));
                continue;
            }
            let Some(workflow) = self.entries[index].workflow.clone() else {
                self.entries[index].policy_problem = Some(format!(
                    "agent policy at {} cannot be checked because flow `{flow_id}` has no valid \
                     graph",
                    path.display()
                ));
                continue;
            };
            match policy.validate(&workflow, &flow_id) {
                Ok(()) => {
                    self.entries[index].policy = Some(policy);
                    self.entries[index].policy_problem = None;
                }
                Err(error) => {
                    self.entries[index].policy_problem = Some(format!(
                        "agent policy at {}: {}",
                        path.display(),
                        policy_reason(error)
                    ));
                }
            }
        }
        self.policy_problems.sort();
        Ok(())
    }

    /// Turn a chosen entry into a usable flow, or report its problem.
    fn resolve_entry(&self, entry: &FlowEntry) -> Result<ResolvedFlow> {
        if let Some(problem) = &entry.problem {
            return Err(Error::Flow(format!(
                "flow `{}` at {} is broken: {problem}",
                entry.label(),
                entry.path.display()
            )));
        }
        let Some(workflow) = entry.workflow.clone() else {
            return Err(Error::Flow(format!(
                "flow `{}` at {} has no validated graph",
                entry.label(),
                entry.path.display()
            )));
        };
        let Some(id) = entry.id.clone() else {
            return Err(Error::Flow(format!(
                "flow at {} has no identity",
                entry.path.display()
            )));
        };
        Ok(ResolvedFlow {
            source: entry.source.clone(),
            id,
            path: entry.path.clone(),
            workflow,
            policy: entry.policy.clone(),
        })
    }
}

/// A flow resolved to a readable, validated graph.
#[derive(Debug, Clone)]
pub struct ResolvedFlow {
    /// The slot the flow came from.
    pub source: FlowRef,
    /// The flow's identity: its embedded name (legacy) or id/name (named).
    pub id: String,
    /// The repository flow file the graph was read from.
    pub path: PathBuf,
    /// The validated graph read from that file.
    pub workflow: Workflow,
    /// The flow's agent policy, when a valid one is committed for it.
    pub policy: Option<Policy>,
}

/// What [`create_flow`] wrote.
#[derive(Debug, Clone)]
pub struct CreatedFlow {
    /// The slot the new flow was written to.
    pub source: FlowRef,
    /// The new flow's identity, equal to its `Workflow.name`.
    pub id: String,
    /// The file the new flow was written to.
    pub path: PathBuf,
    /// The graph exactly as written, at revision 1.
    pub workflow: Workflow,
}

/// Add `workflow` as a new flow in `repo_root`, refusing to overwrite anything.
///
/// The graph, the name and the name's id grammar are checked first. A
/// repository with no flow files writes the legacy slot; any other repository
/// writes `.flow/<name>.toml`. The new file always starts at revision 1,
/// whatever revision the input carried, and is written atomically: a complete
/// temporary file is hard-linked into place, so a second creator either finds
/// the flow already present or fails without leaving a partial file behind.
/// A new flow never renames, rewrites or migrates an existing flow.
///
/// # Errors
///
/// Returns [`Error::Workflow`] when the graph is not valid, [`Error::Flow`]
/// for an invalid or reserved name, a duplicate identity, an unreadable legacy
/// flow (whose identity cannot be checked), or an existing destination path,
/// and [`Error::Io`] for a filesystem failure.
pub fn create_flow(repo_root: impl AsRef<Path>, workflow: &Workflow) -> Result<CreatedFlow> {
    let repo_root = repo_root.as_ref();
    // Refuse a graph the engine would not run before touching the filesystem.
    workflow.validate()?;
    let id = workflow.name.clone();
    validate_id(&id)?;

    let set = FlowSet::discover(repo_root)?;
    if let Some(existing) = set.flow(&id) {
        return Err(Error::Flow(format!(
            "a flow named `{id}` already exists at {}; choose another name",
            existing.path.display()
        )));
    }
    if let Some(legacy) = set.legacy()
        && legacy.id.is_none()
    {
        // The legacy file's identity is its embedded name. When that cannot
        // be read, the new flow's uniqueness cannot be checked, so refuse
        // rather than risk a duplicate once the legacy file is repaired.
        return Err(Error::Flow(format!(
            "cannot add flow `{id}`: the legacy flow at {} cannot be read ({}), so its name \
             cannot be checked; fix or remove it first",
            legacy.path.display(),
            legacy
                .problem
                .as_deref()
                .unwrap_or("the flow has no problem recorded")
        )));
    }

    // First flow of a repository with no flow files: the legacy slot. Any
    // other addition is a named file, even when the legacy slot is free.
    let source = if set.is_empty() {
        FlowRef::Legacy
    } else {
        FlowRef::Named(id.clone())
    };
    let path = flow_path(repo_root, &source);

    // Creation is revision 1; a draft or copied graph's revision is ignored.
    let mut created = workflow.clone();
    created.revision = 1;
    let text = created.to_toml()?;
    write_new(&path, &text, &id)?;

    Ok(CreatedFlow {
        source,
        id,
        path,
        workflow: created,
    })
}

/// Read one flow slot into an entry, recording any problem instead of
/// returning it: discovery reports broken flows, it does not hide them.
fn read_entry(source: FlowRef, path: PathBuf) -> FlowEntry {
    let named_id = match &source {
        FlowRef::Legacy => None,
        FlowRef::Named(id) => Some(id.clone()),
    };
    let mut entry = FlowEntry {
        source,
        id: named_id.clone(),
        path: path.clone(),
        revision: None,
        workflow: None,
        policy: None,
        policy_problem: None,
        problem: None,
    };

    let text = match fs::read_to_string(&path) {
        Ok(text) => text,
        Err(error) => {
            entry.problem = Some(format!("cannot read the flow file: {error}"));
            return entry;
        }
    };
    let workflow = match Workflow::parse(&text) {
        Ok(workflow) => workflow,
        Err(error) => {
            entry.problem = Some(error.to_string());
            return entry;
        }
    };
    entry.revision = Some(workflow.revision);

    if let Some(id) = named_id.as_deref() {
        if workflow.name != id {
            entry.problem = Some(format!(
                "the workflow's name `{}` does not match its file id `{id}`; a named flow's \
                 name must equal its id",
                workflow.name
            ));
            return entry;
        }
    } else {
        entry.id = Some(workflow.name.clone());
    }

    if let Err(error) = workflow.validate() {
        entry.problem = Some(error.to_string());
        return entry;
    }
    entry.workflow = Some(workflow);
    entry
}

/// Refuse a flow set whose identities are not unique.
fn check_unique(entries: &[FlowEntry]) -> Result<()> {
    let mut seen: BTreeMap<&str, &FlowEntry> = BTreeMap::new();
    for entry in entries {
        let Some(id) = entry.id.as_deref() else {
            continue;
        };
        if let Some(first) = seen.insert(id, entry) {
            return Err(Error::Flow(format!(
                "duplicate flow name `{id}`: {} and {} both use it; every flow in a repository \
                 must have a unique name",
                first.path.display(),
                entry.path.display()
            )));
        }
    }
    Ok(())
}

/// The sentence inside a policy error, for a note that already names the file.
fn policy_reason(error: Error) -> String {
    match error {
        Error::Flow(reason) => reason,
        other => other.to_string(),
    }
}

/// Create `path` with `contents` only when it does not exist yet.
///
/// The temporary file is fully written first and then hard-linked to `path`, so
/// the destination appears with complete content and the link itself is the
/// create-if-absent claim: when another writer got there first, `hard_link`
/// fails with `AlreadyExists` and this writer leaves nothing behind.
fn write_new(path: &Path, contents: &str, id: &str) -> Result<()> {
    static NEXT: AtomicU64 = AtomicU64::new(0);

    let Some(name) = path.file_name() else {
        return Err(Error::Flow(format!(
            "cannot create flow `{id}`: {} has no file name",
            path.display()
        )));
    };
    let parent = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    fs::create_dir_all(parent).map_err(|error| Error::io(parent, error))?;

    let temporary = parent.join(format!(
        ".{}.tmp.{}.{}",
        name.to_string_lossy(),
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ));
    if let Err(error) = fs::write(&temporary, contents) {
        let _ = fs::remove_file(&temporary);
        return Err(Error::io(&temporary, error));
    }
    let claimed = fs::hard_link(&temporary, path);
    let _ = fs::remove_file(&temporary);
    match claimed {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {
            Err(Error::Flow(format!(
                "flow `{id}` already exists at {}; another writer created it first",
                path.display()
            )))
        }
        Err(error) => Err(Error::Flow(format!(
            "cannot create flow `{id}` at {}: {error}",
            path.display()
        ))),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::TempDir;

    /// A minimal valid gate-only graph as TOML.
    fn flow_toml(name: &str, revision: u32) -> String {
        format!(
            r#"schema = 3
name = "{name}"
revision = {revision}

[[step]]
id = "check"
kind = "gate"
command = "true"
depends_on = []
"#
        )
    }

    /// A minimal valid workflow named `name` at revision 1.
    fn workflow(name: &str) -> Workflow {
        Workflow::parse(&flow_toml(name, 1)).expect("the test workflow parses")
    }

    /// Write a valid flow into `source` under `root`.
    fn seed(root: &Path, source: &FlowRef, name: &str, revision: u32) {
        let path = flow_path(root, source);
        fs::create_dir_all(path.parent().expect("the flow folder")).expect("create .flow");
        fs::write(path, flow_toml(name, revision)).expect("write the flow");
    }

    /// The file names currently in `.flow/`, sorted.
    fn flow_dir_names(root: &Path) -> Vec<String> {
        let mut names: Vec<String> = fs::read_dir(layout::dir(root))
            .map(|read| {
                read.flatten()
                    .map(|item| item.file_name().to_string_lossy().into_owned())
                    .collect()
            })
            .unwrap_or_default();
        names.sort();
        names
    }

    #[test]
    fn valid_ids_are_lowercase_file_safe_and_bounded() {
        for id in [
            "a",
            "review",
            "my-flow",
            "a1",
            "a-b-c",
            &"a".repeat(MAX_ID_LEN),
        ] {
            assert!(is_valid_id(id), "`{id}` should be valid");
            validate_id(id).unwrap_or_else(|error| panic!("`{id}`: {error}"));
        }
        for id in [
            "",
            "Review",
            "workflow",
            "1flow",
            "my_flow",
            "my.flow",
            "flow/name",
            "flow name",
            "-flow",
            "é",
            &"a".repeat(MAX_ID_LEN + 1),
        ] {
            assert!(!is_valid_id(id), "`{id}` should be invalid");
            assert!(validate_id(id).is_err(), "`{id}` should be refused");
        }
        let error = validate_id("workflow").expect_err("workflow is reserved");
        assert!(error.to_string().contains("reserved"), "{error}");
    }

    #[test]
    fn flow_refs_name_the_legacy_and_named_slots() {
        let root = Path::new("/repo");
        assert_eq!(
            flow_path(root, &FlowRef::Legacy),
            layout::workflow_file(root)
        );
        assert_eq!(
            flow_path(root, &FlowRef::Named("review".to_owned())),
            Path::new("/repo/.flow/review.toml")
        );
        assert!(FlowRef::Legacy.is_legacy());
        assert_eq!(FlowRef::Legacy.named_id(), None);
        assert_eq!(
            FlowRef::Named("review".to_owned()).named_id(),
            Some("review")
        );
        assert!(FlowRef::is_reserved("workflow"));
        assert!(!FlowRef::is_reserved("review"));
    }

    #[test]
    fn the_legacy_flow_is_discovered_by_its_embedded_name() {
        let dir = TempDir::new();
        // The legacy slot's identity is its embedded name; a legacy name does
        // not have to be id-shaped, so an existing file keeps working.
        seed(dir.path(), &FlowRef::Legacy, "My Flow", 4);

        let set = FlowSet::discover(dir.path()).expect("discover");
        assert_eq!(set.entries().len(), 1);
        let entry = &set.entries()[0];
        assert_eq!(entry.source, FlowRef::Legacy);
        assert_eq!(entry.id.as_deref(), Some("My Flow"));
        assert_eq!(entry.path, layout::workflow_file(dir.path()));
        assert_eq!(entry.revision, Some(4));
        assert!(entry.is_valid());
        assert_eq!(
            entry.workflow.as_ref().expect("graph").name,
            "My Flow".to_owned()
        );
        assert_eq!(
            set.legacy().map(|legacy| legacy.id.as_deref()),
            Some(Some("My Flow"))
        );
    }

    #[test]
    fn a_named_flow_is_discovered_by_its_file_id() {
        let dir = TempDir::new();
        seed(
            dir.path(),
            &FlowRef::Named("review".to_owned()),
            "review",
            3,
        );

        let set = FlowSet::discover(dir.path()).expect("discover");
        assert_eq!(set.entries().len(), 1);
        let entry = &set.entries()[0];
        assert_eq!(entry.source, FlowRef::Named("review".to_owned()));
        assert_eq!(entry.id.as_deref(), Some("review"));
        assert_eq!(entry.path, layout::named_flow_file(dir.path(), "review"));
        assert_eq!(entry.revision, Some(3));
        assert!(entry.is_valid());
        assert!(set.legacy().is_none());
    }

    #[test]
    fn legacy_and_named_flows_are_listed_together_legacy_first() {
        let dir = TempDir::new();
        seed(dir.path(), &FlowRef::Legacy, "implement", 1);
        seed(
            dir.path(),
            &FlowRef::Named("review".to_owned()),
            "review",
            2,
        );
        seed(dir.path(), &FlowRef::Named("build".to_owned()), "build", 5);

        let set = FlowSet::discover(dir.path()).expect("discover");
        let labels: Vec<Option<&str>> = set
            .entries()
            .iter()
            .map(|entry| entry.id.as_deref())
            .collect();
        assert_eq!(
            labels,
            vec![Some("implement"), Some("build"), Some("review")]
        );
        assert!(set.entries().iter().all(FlowEntry::is_valid));
    }

    #[test]
    fn unrelated_files_and_subdirectories_are_ignored() {
        let dir = TempDir::new();
        let folder = layout::dir(dir.path());
        fs::create_dir_all(folder.join("nested")).expect("nested folder");
        fs::write(folder.join("notes.txt"), "not a flow").expect("notes");
        fs::write(folder.join("README.md"), "not a flow").expect("readme");
        fs::write(folder.join("MyFlow.toml"), flow_toml("MyFlow", 1)).expect("uppercase name");
        fs::write(folder.join("bad_name.toml"), flow_toml("bad_name", 1)).expect("underscore");
        fs::write(folder.join(".hidden.toml"), flow_toml("hidden", 1)).expect("hidden");
        fs::write(folder.join("workflow.toml.bak"), flow_toml("implement", 1)).expect("backup");
        fs::write(folder.join("nested/deep.toml"), flow_toml("deep", 1)).expect("nested flow");
        fs::create_dir_all(folder.join("other.toml")).expect("a directory named like a flow");
        seed(dir.path(), &FlowRef::Legacy, "implement", 1);
        seed(
            dir.path(),
            &FlowRef::Named("review".to_owned()),
            "review",
            1,
        );

        let set = FlowSet::discover(dir.path()).expect("discover");
        let ids: Vec<Option<&str>> = set
            .entries()
            .iter()
            .map(|entry| entry.id.as_deref())
            .collect();
        assert_eq!(ids, vec![Some("implement"), Some("review")]);
        assert!(set.entries().iter().all(FlowEntry::is_valid));
    }

    #[test]
    fn a_repository_without_a_flow_folder_has_an_empty_set() {
        let dir = TempDir::new();
        let set = FlowSet::discover(dir.path()).expect("discover");
        assert!(set.is_empty());
        assert!(set.entries().is_empty());
        assert!(set.legacy().is_none());
        assert!(matches!(set.resolve_default(), Err(Error::Flow(_))));
    }

    #[test]
    fn a_broken_legacy_flow_is_reported_not_hidden() {
        let dir = TempDir::new();
        let path = layout::workflow_file(dir.path());
        fs::create_dir_all(path.parent().expect("folder")).expect("create .flow");
        fs::write(&path, "this is not toml = = =").expect("write broken");

        let set = FlowSet::discover(dir.path()).expect("discover");
        assert_eq!(set.entries().len(), 1);
        let entry = &set.entries()[0];
        assert_eq!(entry.source, FlowRef::Legacy);
        assert_eq!(
            entry.id, None,
            "an unparseable legacy file has no known identity"
        );
        assert_eq!(entry.revision, None);
        assert!(entry.workflow.is_none());
        assert!(!entry.is_valid());
        assert!(entry.problem.is_some());
    }

    #[test]
    fn a_broken_named_flow_keeps_its_slot_id_and_reports_the_problem() {
        let dir = TempDir::new();
        let folder = layout::dir(dir.path());
        fs::create_dir_all(&folder).expect("folder");
        fs::write(folder.join("malformed.toml"), "not toml").expect("malformed");
        fs::write(
            folder.join("invalid-graph.toml"),
            r#"schema = 3
name = "invalid-graph"
revision = 2

[[step]]
id = "check"
kind = "gate"
command = "true"
depends_on = ["missing"]
"#,
        )
        .expect("invalid graph");
        fs::write(folder.join("mismatch.toml"), flow_toml("other-name", 3))
            .expect("mismatched name");
        fs::write(folder.join("unreadable.toml"), [0xff, 0xfe, 0xfd]).expect("non-utf8");

        let set = FlowSet::discover(dir.path()).expect("discover");
        let labels: Vec<Option<&str>> = set
            .entries()
            .iter()
            .map(|entry| entry.id.as_deref())
            .collect();
        assert_eq!(
            labels,
            vec![
                Some("invalid-graph"),
                Some("malformed"),
                Some("mismatch"),
                Some("unreadable")
            ]
        );
        assert!(set.entries().iter().all(|entry| !entry.is_valid()));

        let invalid_graph = set.flow("invalid-graph").expect("entry");
        assert_eq!(invalid_graph.revision, Some(2));
        assert!(invalid_graph.workflow.is_none());
        assert!(
            invalid_graph
                .problem
                .as_deref()
                .is_some_and(|problem| problem.contains("missing")),
            "{:?}",
            invalid_graph.problem
        );

        let malformed = set.flow("malformed").expect("entry");
        assert_eq!(malformed.revision, None);
        assert!(malformed.problem.is_some());

        let mismatch = set.flow("mismatch").expect("entry");
        assert_eq!(mismatch.revision, Some(3));
        assert!(
            mismatch
                .problem
                .as_deref()
                .is_some_and(|problem| problem.contains("does not match")),
            "{:?}",
            mismatch.problem
        );

        let unreadable = set.flow("unreadable").expect("entry");
        assert_eq!(unreadable.revision, None);
        assert!(
            unreadable
                .problem
                .as_deref()
                .is_some_and(|problem| problem.contains("cannot read")),
            "{:?}",
            unreadable.problem
        );
    }

    #[test]
    fn duplicate_flow_names_are_refused_at_discovery() {
        let dir = TempDir::new();
        // The legacy slot is named review, and a named review.toml also exists.
        seed(dir.path(), &FlowRef::Legacy, "review", 1);
        seed(
            dir.path(),
            &FlowRef::Named("review".to_owned()),
            "review",
            1,
        );

        let error = FlowSet::discover(dir.path()).expect_err("duplicate names are refused");
        let message = error.to_string();
        assert!(
            message.contains("duplicate flow name `review`"),
            "{message}"
        );
        assert!(message.contains("workflow.toml"), "{message}");
        assert!(message.contains("review.toml"), "{message}");
    }

    #[test]
    fn a_broken_named_file_still_occupies_its_id_for_duplicates() {
        let dir = TempDir::new();
        seed(dir.path(), &FlowRef::Legacy, "review", 1);
        let folder = layout::dir(dir.path());
        fs::write(folder.join("review.toml"), "not toml").expect("broken named");

        let error = FlowSet::discover(dir.path()).expect_err("slot ids collide");
        assert!(error.to_string().contains("duplicate flow name `review`"));
    }

    #[test]
    fn a_mismatched_named_file_does_not_collide_with_the_legacy_name() {
        let dir = TempDir::new();
        seed(dir.path(), &FlowRef::Legacy, "implement", 1);
        // The file slot is `other`, but its content claims another name. The
        // slot id is what the set reserves; the content is reported broken.
        let folder = layout::dir(dir.path());
        fs::write(folder.join("other.toml"), flow_toml("implement", 1)).expect("mismatch");

        let set = FlowSet::discover(dir.path()).expect("no duplicate slot ids");
        assert_eq!(set.entries().len(), 2);
        let other = set.flow("other").expect("entry");
        assert!(!other.is_valid());
        assert!(
            other
                .problem
                .as_deref()
                .is_some_and(|problem| problem.contains("does not match"))
        );
        // The default is still the valid legacy flow; the broken extra flow
        // does not hide it.
        let resolved = set.resolve_default().expect("legacy default");
        assert_eq!(resolved.source, FlowRef::Legacy);
        assert_eq!(resolved.id, "implement");
    }

    #[test]
    fn the_legacy_flow_is_the_default_even_when_named_flows_exist() {
        let dir = TempDir::new();
        seed(dir.path(), &FlowRef::Legacy, "implement", 1);
        seed(
            dir.path(),
            &FlowRef::Named("review".to_owned()),
            "review",
            1,
        );

        let set = FlowSet::discover(dir.path()).expect("discover");
        for resolved in [
            set.resolve_default().expect("default"),
            set.resolve(None).expect("resolve without selection"),
        ] {
            assert_eq!(resolved.source, FlowRef::Legacy);
            assert_eq!(resolved.id, "implement");
            assert_eq!(resolved.path, layout::workflow_file(dir.path()));
            assert_eq!(resolved.workflow.name, "implement");
        }
    }

    #[test]
    fn a_sole_named_flow_is_the_default_when_there_is_no_legacy_flow() {
        let dir = TempDir::new();
        seed(
            dir.path(),
            &FlowRef::Named("review".to_owned()),
            "review",
            7,
        );

        let set = FlowSet::discover(dir.path()).expect("discover");
        let resolved = set.resolve_default().expect("sole flow");
        assert_eq!(resolved.source, FlowRef::Named("review".to_owned()));
        assert_eq!(resolved.id, "review");
        assert_eq!(resolved.path, layout::named_flow_file(dir.path(), "review"));
        assert_eq!(resolved.workflow.revision, 7);
    }

    #[test]
    fn multiple_named_flows_without_a_legacy_default_are_ambiguous() {
        let dir = TempDir::new();
        seed(
            dir.path(),
            &FlowRef::Named("review".to_owned()),
            "review",
            1,
        );
        seed(dir.path(), &FlowRef::Named("run".to_owned()), "run", 1);

        let set = FlowSet::discover(dir.path()).expect("discover");
        let error = set.resolve_default().expect_err("ambiguous");
        let message = error.to_string();
        assert!(message.contains("review"), "{message}");
        assert!(message.contains("run"), "{message}");
        assert!(message.contains("explicitly"), "{message}");
        assert!(matches!(error, Error::Flow(_)));
    }

    #[test]
    fn a_broken_extra_named_flow_does_not_let_the_default_pick_the_valid_one() {
        let dir = TempDir::new();
        seed(
            dir.path(),
            &FlowRef::Named("review".to_owned()),
            "review",
            1,
        );
        let folder = layout::dir(dir.path());
        fs::write(folder.join("broken.toml"), "not toml").expect("broken named");

        let set = FlowSet::discover(dir.path()).expect("discover");
        let error = set
            .resolve_default()
            .expect_err("two named flows are ambiguous even when one is broken");
        let message = error.to_string();
        assert!(message.contains("review"), "{message}");
        assert!(message.contains("broken"), "{message}");
        assert!(message.contains("explicitly"), "{message}");
    }

    #[test]
    fn a_broken_default_is_an_error_not_a_fallback() {
        let dir = TempDir::new();
        let path = layout::workflow_file(dir.path());
        fs::create_dir_all(path.parent().expect("folder")).expect("create .flow");
        fs::write(
            &path,
            flow_toml("implement", 1).replace("depends_on = []", "depends_on = [\"missing\"]"),
        )
        .expect("broken legacy graph");
        seed(
            dir.path(),
            &FlowRef::Named("review".to_owned()),
            "review",
            1,
        );

        let set = FlowSet::discover(dir.path()).expect("discover");
        let error = set
            .resolve_default()
            .expect_err("a broken legacy default is refused");
        let message = error.to_string();
        assert!(message.contains("implement"), "{message}");
        assert!(message.contains("broken"), "{message}");
        // No silent fallback to the valid named flow.
        assert!(!message.contains("review"), "{message}");

        // A sole named flow that is broken is also an error, not skipped.
        let other = TempDir::new();
        let folder = layout::dir(other.path());
        fs::create_dir_all(&folder).expect("folder");
        fs::write(folder.join("review.toml"), "not toml").expect("broken named");
        let only_broken = FlowSet::discover(other.path()).expect("discover");
        let error = only_broken
            .resolve_default()
            .expect_err("a sole broken flow is refused");
        assert!(error.to_string().contains("broken"), "{error}");
    }

    #[test]
    fn an_explicit_selection_wins_over_the_legacy_default() {
        let dir = TempDir::new();
        seed(dir.path(), &FlowRef::Legacy, "implement", 1);
        seed(
            dir.path(),
            &FlowRef::Named("review".to_owned()),
            "review",
            1,
        );

        let set = FlowSet::discover(dir.path()).expect("discover");
        let named = set
            .resolve(Some("review"))
            .expect("explicit named selection");
        assert_eq!(named.source, FlowRef::Named("review".to_owned()));
        assert_eq!(named.id, "review");
        assert_eq!(named.workflow.name, "review");

        // The legacy flow is selected by its embedded name, not by its path.
        let legacy = set
            .resolve(Some("implement"))
            .expect("explicit legacy selection");
        assert_eq!(legacy.source, FlowRef::Legacy);
        assert_eq!(legacy.id, "implement");
    }

    #[test]
    fn an_explicit_selection_of_a_broken_flow_is_an_error() {
        let dir = TempDir::new();
        seed(dir.path(), &FlowRef::Legacy, "implement", 1);
        let folder = layout::dir(dir.path());
        fs::write(
            folder.join("review.toml"),
            flow_toml("review", 1).replace("depends_on = []", "depends_on = [\"missing\"]"),
        )
        .expect("broken named");

        let set = FlowSet::discover(dir.path()).expect("discover");
        let error = set
            .resolve(Some("review"))
            .expect_err("a broken explicit selection is refused");
        let message = error.to_string();
        assert!(message.contains("review"), "{message}");
        assert!(message.contains("broken"), "{message}");
        // It must not fall back to the valid legacy default.
        assert!(matches!(error, Error::Flow(_)));
    }

    #[test]
    fn an_unknown_selection_names_the_available_flows() {
        let dir = TempDir::new();
        seed(dir.path(), &FlowRef::Legacy, "implement", 1);
        seed(
            dir.path(),
            &FlowRef::Named("review".to_owned()),
            "review",
            1,
        );

        let set = FlowSet::discover(dir.path()).expect("discover");
        let error = set.resolve(Some("missing")).expect_err("unknown selection");
        let message = error.to_string();
        assert!(message.contains("no flow named `missing`"), "{message}");
        assert!(message.contains("implement"), "{message}");
        assert!(message.contains("review"), "{message}");
    }

    #[test]
    fn a_broken_legacy_flow_cannot_be_selected_but_named_flows_still_can() {
        let dir = TempDir::new();
        let legacy = layout::workflow_file(dir.path());
        fs::create_dir_all(legacy.parent().expect("folder")).expect("create .flow");
        fs::write(&legacy, "not toml").expect("broken legacy");
        seed(
            dir.path(),
            &FlowRef::Named("review".to_owned()),
            "review",
            1,
        );

        let set = FlowSet::discover(dir.path()).expect("discover");
        // The legacy identity is unreadable, so it cannot be named.
        let error = set
            .resolve_selected("implement")
            .expect_err("unknown legacy identity");
        assert!(
            error.to_string().contains("workflow.toml (unreadable)"),
            "{error}"
        );
        // An explicit valid named flow is still resolvable.
        let resolved = set
            .resolve(Some("review"))
            .expect("explicit named selection");
        assert_eq!(resolved.source, FlowRef::Named("review".to_owned()));
        // The default, however, is the broken legacy flow and is an error.
        assert!(set.resolve_default().is_err());
    }

    #[test]
    fn the_first_flow_of_an_empty_repository_writes_the_legacy_slot() {
        let dir = TempDir::new();
        let mut input = workflow("build");
        input.revision = 7;

        let created = create_flow(dir.path(), &input).expect("create the first flow");
        assert_eq!(created.source, FlowRef::Legacy);
        assert_eq!(created.id, "build");
        assert_eq!(created.path, layout::workflow_file(dir.path()));
        assert_eq!(created.workflow.revision, 1);
        assert_eq!(
            input.revision, 7,
            "creation does not alter the caller's graph"
        );

        let on_disk = Workflow::read(&created.path).expect("read the new flow");
        assert_eq!(on_disk.revision, 1);
        assert_eq!(on_disk.name, "build");
        assert_eq!(flow_dir_names(dir.path()), vec!["workflow.toml"]);

        let set = FlowSet::discover(dir.path()).expect("discover");
        assert_eq!(set.entries().len(), 1);
        assert_eq!(
            set.legacy().and_then(|entry| entry.id.as_deref()),
            Some("build")
        );
        assert_eq!(set.entries()[0].revision, Some(1));
    }

    #[test]
    fn a_repository_with_flows_gets_additional_named_files_at_revision_one() {
        let dir = TempDir::new();
        seed(dir.path(), &FlowRef::Legacy, "implement", 9);
        let legacy_before = fs::read(layout::workflow_file(dir.path())).expect("read legacy");

        let mut input = workflow("review");
        input.revision = 4;
        let created = create_flow(dir.path(), &input).expect("add a named flow");
        assert_eq!(created.source, FlowRef::Named("review".to_owned()));
        assert_eq!(created.id, "review");
        assert_eq!(created.path, layout::named_flow_file(dir.path(), "review"));
        assert_eq!(created.workflow.revision, 1);

        let on_disk = Workflow::read(&created.path).expect("read the named flow");
        assert_eq!(on_disk.revision, 1);
        assert_eq!(on_disk.name, "review");
        let legacy_after = fs::read(layout::workflow_file(dir.path())).expect("read legacy");
        assert_eq!(
            legacy_before, legacy_after,
            "adding a flow leaves the legacy file byte-for-byte unchanged"
        );
        assert_eq!(
            flow_dir_names(dir.path()),
            vec!["review.toml", "workflow.toml"]
        );

        let set = FlowSet::discover(dir.path()).expect("discover");
        assert_eq!(set.entries().len(), 2);
        assert!(set.entries().iter().all(FlowEntry::is_valid));
    }

    #[test]
    fn a_named_only_repository_keeps_writing_named_files() {
        let dir = TempDir::new();
        seed(
            dir.path(),
            &FlowRef::Named("review".to_owned()),
            "review",
            1,
        );

        let created = create_flow(dir.path(), &workflow("build")).expect("add a flow");
        assert_eq!(created.source, FlowRef::Named("build".to_owned()));
        assert_eq!(created.path, layout::named_flow_file(dir.path(), "build"));
        assert!(
            !layout::workflow_file(dir.path()).exists(),
            "a repository with flow files never starts using the legacy slot"
        );
        assert_eq!(
            flow_dir_names(dir.path()),
            vec!["build.toml", "review.toml"]
        );

        let set = FlowSet::discover(dir.path()).expect("discover");
        assert_eq!(set.entries().len(), 2);
        assert!(
            set.resolve_default()
                .expect_err("two named flows")
                .to_string()
                .contains("choose a flow explicitly")
        );
    }

    #[test]
    fn unrelated_files_do_not_stop_a_fresh_repository_using_the_legacy_slot() {
        let dir = TempDir::new();
        let folder = layout::dir(dir.path());
        fs::create_dir_all(&folder).expect("create .flow");
        fs::write(folder.join("notes.txt"), "not a flow").expect("notes");

        let created = create_flow(dir.path(), &workflow("build")).expect("first flow");
        assert_eq!(created.source, FlowRef::Legacy);
        assert_eq!(created.path, layout::workflow_file(dir.path()));
        assert_eq!(
            flow_dir_names(dir.path()),
            vec!["notes.txt", "workflow.toml"]
        );
    }

    #[test]
    fn creation_validates_the_graph_before_writing_anything() {
        let dir = TempDir::new();
        let broken = Workflow::parse(
            &flow_toml("build", 1).replace("depends_on = []", "depends_on = [\"missing\"]"),
        )
        .expect("parse");

        let error = create_flow(dir.path(), &broken).expect_err("invalid graph");
        assert!(matches!(error, Error::Workflow(_)), "{error}");
        assert!(
            !layout::dir(dir.path()).exists(),
            "a refused graph creates no .flow folder"
        );
    }

    #[test]
    fn creation_refuses_invalid_ids_and_the_reserved_name() {
        let dir = TempDir::new();
        for name in [
            "Bad",
            "my_flow",
            "1flow",
            "",
            "workflow",
            &"a".repeat(MAX_ID_LEN + 1),
        ] {
            let error = match create_flow(dir.path(), &workflow(name)) {
                Ok(_) => panic!("`{name}` must be refused"),
                Err(error) => error,
            };
            assert!(matches!(error, Error::Flow(_)), "`{name}`: {error}");
            assert!(
                !layout::dir(dir.path()).exists(),
                "`{name}` must not create .flow"
            );
        }
        // `workflow` gets its own reserved-slot message.
        let error = create_flow(dir.path(), &workflow("workflow")).expect_err("reserved");
        assert!(error.to_string().contains("reserved"), "{error}");
    }

    #[test]
    fn creation_refuses_a_name_already_used_by_the_legacy_flow() {
        let dir = TempDir::new();
        seed(dir.path(), &FlowRef::Legacy, "implement", 1);
        let before = fs::read(layout::workflow_file(dir.path())).expect("read legacy");

        let error = create_flow(dir.path(), &workflow("implement")).expect_err("duplicate name");
        let message = error.to_string();
        assert!(message.contains("already exists"), "{message}");
        assert!(message.contains("implement"), "{message}");
        assert_eq!(
            fs::read(layout::workflow_file(dir.path())).expect("read legacy"),
            before,
            "the existing legacy flow is untouched"
        );
        assert!(!layout::named_flow_file(dir.path(), "implement").exists());
        assert_eq!(flow_dir_names(dir.path()), vec!["workflow.toml"]);
    }

    #[test]
    fn creation_refuses_a_name_already_used_by_a_named_flow() {
        let dir = TempDir::new();
        seed(dir.path(), &FlowRef::Legacy, "implement", 1);
        seed(
            dir.path(),
            &FlowRef::Named("review".to_owned()),
            "review",
            3,
        );
        let before = fs::read(layout::named_flow_file(dir.path(), "review")).expect("read");

        let error = create_flow(dir.path(), &workflow("review")).expect_err("duplicate name");
        assert!(error.to_string().contains("already exists"), "{error}");
        assert_eq!(
            fs::read(layout::named_flow_file(dir.path(), "review")).expect("read"),
            before,
            "the existing named flow is untouched"
        );
        assert_eq!(
            flow_dir_names(dir.path()),
            vec!["review.toml", "workflow.toml"]
        );
    }

    #[test]
    fn creation_refuses_an_existing_legacy_path_even_when_it_is_not_a_flow() {
        let dir = TempDir::new();
        // A directory named workflow.toml is not a flow file (discovery skips
        // subdirectories), so the set is empty and the legacy slot is chosen.
        let path = layout::workflow_file(dir.path());
        fs::create_dir_all(&path).expect("a directory at the legacy path");

        let error = create_flow(dir.path(), &workflow("build")).expect_err("existing path");
        assert!(error.to_string().contains("already exists"), "{error}");
        assert!(path.is_dir(), "the existing path is left alone");
        assert_eq!(flow_dir_names(dir.path()), vec!["workflow.toml"]);
    }

    #[test]
    fn creation_refuses_when_the_legacy_flow_cannot_be_read() {
        let dir = TempDir::new();
        let legacy = layout::workflow_file(dir.path());
        fs::create_dir_all(legacy.parent().expect("folder")).expect("create .flow");
        fs::write(&legacy, "not toml").expect("broken legacy");

        let error = create_flow(dir.path(), &workflow("build")).expect_err("unreadable legacy");
        let message = error.to_string();
        assert!(message.contains("cannot add flow `build`"), "{message}");
        assert!(message.contains("legacy flow"), "{message}");
        assert_eq!(flow_dir_names(dir.path()), vec!["workflow.toml"]);
    }

    #[test]
    fn creation_allows_another_flow_beside_a_broken_named_file() {
        let dir = TempDir::new();
        seed(dir.path(), &FlowRef::Legacy, "implement", 1);
        let folder = layout::dir(dir.path());
        fs::write(folder.join("broken.toml"), "not toml").expect("broken named");

        let created =
            create_flow(dir.path(), &workflow("build")).expect("add beside a broken flow");
        assert_eq!(created.source, FlowRef::Named("build".to_owned()));
        let set = FlowSet::discover(dir.path()).expect("discover");
        assert_eq!(set.entries().len(), 3);
        assert!(!set.flow("broken").expect("broken entry").is_valid());
        assert!(set.flow("build").expect("new entry").is_valid());
    }

    #[test]
    fn concurrent_creates_of_the_same_name_let_exactly_one_win() {
        let dir = TempDir::new();
        let root = dir.path();
        let graph = workflow("first");
        let results = std::thread::scope(|scope| {
            let handles: Vec<_> = (0..8)
                .map(|_| scope.spawn(|| create_flow(root, &graph)))
                .collect();
            handles
                .into_iter()
                .map(|handle| handle.join().expect("the creator thread finishes"))
                .collect::<Vec<_>>()
        });

        let successes = results.iter().filter(|result| result.is_ok()).count();
        let failures: Vec<&Error> = results
            .iter()
            .filter_map(|result| result.as_ref().err())
            .collect();
        assert_eq!(successes, 1, "exactly one creator writes the flow");
        assert_eq!(failures.len(), 7);
        assert!(
            failures
                .iter()
                .all(|error| error.to_string().contains("already exists")),
            "{failures:?}"
        );
        assert_eq!(flow_dir_names(dir.path()), vec!["workflow.toml"]);
        let set = FlowSet::discover(dir.path()).expect("discover");
        assert_eq!(set.entries().len(), 1);
        assert!(set.entries()[0].is_valid());
        assert_eq!(set.entries()[0].id.as_deref(), Some("first"));
        assert_eq!(set.entries()[0].revision, Some(1));
    }

    #[test]
    fn concurrent_creates_of_different_names_leave_a_consistent_set() {
        let dir = TempDir::new();
        // Seed a legacy flow so every creator chooses a named file and no one
        // races for the legacy slot.
        seed(dir.path(), &FlowRef::Legacy, "implement", 1);
        let root = dir.path();
        let names: Vec<String> = (0..6).map(|index| format!("flow-{index}")).collect();
        let results = std::thread::scope(|scope| {
            let handles: Vec<_> = names
                .iter()
                .map(|name| {
                    let graph = workflow(name);
                    scope.spawn(move || (name.clone(), create_flow(root, &graph)))
                })
                .collect();
            handles
                .into_iter()
                .map(|handle| handle.join().expect("the creator thread finishes"))
                .collect::<Vec<_>>()
        });

        for (name, result) in &results {
            let created = result
                .as_ref()
                .unwrap_or_else(|error| panic!("creating `{name}` failed: {error}"));
            assert_eq!(created.source, FlowRef::Named(name.clone()));
            assert_eq!(created.workflow.revision, 1);
        }
        let set = FlowSet::discover(root).expect("discover");
        assert_eq!(set.entries().len(), 7);
        assert!(set.entries().iter().all(FlowEntry::is_valid));
        for name in &names {
            assert!(set.flow(name).is_some_and(FlowEntry::is_valid), "{name}");
        }
        let names_on_disk = flow_dir_names(root);
        assert_eq!(names_on_disk.len(), 7);
        assert!(
            names_on_disk
                .iter()
                .all(|name| !name.starts_with('.') && name.ends_with(".toml")),
            "no temporary files are left behind: {names_on_disk:?}"
        );
    }

    #[test]
    fn concurrent_creates_on_an_empty_repository_leave_one_consistent_legacy_slot() {
        let dir = TempDir::new();
        let root = dir.path();
        let names: Vec<String> = (0..8).map(|index| format!("flow-{index}")).collect();
        let results = std::thread::scope(|scope| {
            let handles: Vec<_> = names
                .iter()
                .map(|name| {
                    let graph = workflow(name);
                    scope.spawn(move || (name.clone(), create_flow(root, &graph)))
                })
                .collect();
            handles
                .into_iter()
                .map(|handle| handle.join().expect("the creator thread finishes"))
                .collect::<Vec<_>>()
        });

        let set = FlowSet::discover(root).expect("discover");
        let mut expected: Vec<&str> = results
            .iter()
            .filter(|(_, result)| result.is_ok())
            .map(|(name, _)| name.as_str())
            .collect();
        expected.sort_unstable();

        // Every flow that succeeded is present once, valid, at revision 1,
        // and no creator's failure left a partial or temporary file.
        let mut actual: Vec<&str> = set
            .entries()
            .iter()
            .map(|entry| entry.id.as_deref().expect("every entry has an identity"))
            .collect();
        actual.sort_unstable();
        assert_eq!(actual, expected, "the set matches the creators that won");
        assert!(!set.is_empty());
        assert!(set.entries().iter().all(FlowEntry::is_valid));
        assert!(set.entries().iter().all(|entry| entry.revision == Some(1)));
        let names_on_disk = flow_dir_names(root);
        assert!(
            names_on_disk
                .iter()
                .all(|name| !name.starts_with('.') && name.ends_with(".toml")),
            "no temporary files are left behind: {names_on_disk:?}"
        );
    }
}
