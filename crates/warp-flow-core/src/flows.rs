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

use crate::artifact::Document;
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

/// One run that pins a flow identity in its issue folder.
///
/// A run pins its chosen graph at `.scratch/<slug>/workflow.toml` (and a
/// policy beside it), so a pin outlives every later edit of the repository
/// flow. Deleting a flow refuses while any pin still names it, and names these
/// runs so a person can see what would be left behind.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PinnedRun {
    /// The issue folder that holds the pin.
    pub issue: PathBuf,
    /// The issue folder's name (`.scratch/<id>`).
    pub id: String,
    /// The `status` recorded in the issue's `run.md`, when readable.
    pub status: Option<String>,
}

impl PinnedRun {
    /// A short human label: the issue id and its run status when known.
    pub fn label(&self) -> String {
        match &self.status {
            Some(status) => format!("{} ({status})", self.id),
            None => self.id.clone(),
        }
    }
}

/// What [`rename_flow`] wrote.
#[derive(Debug, Clone)]
pub struct RenamedFlow {
    /// The slot the flow occupies after the rename (its slot is preserved).
    pub source: FlowRef,
    /// The flow's identity before the rename.
    pub previous_id: String,
    /// The flow's new identity, equal to its `Workflow.name`.
    pub id: String,
    /// The file the flow lives in after the rename.
    pub path: PathBuf,
    /// The graph as written, at the next revision.
    pub workflow: Workflow,
    /// The agent policy carried across the rename, when the flow had one.
    pub policy: Option<Policy>,
}

/// What [`duplicate_flow`] wrote.
#[derive(Debug, Clone)]
pub struct DuplicatedFlow {
    /// The new flow file, created in the named slot.
    pub flow: CreatedFlow,
    /// The fresh policy proposed for the new flow's harness steps, if it has
    /// any. The source flow's policy is never copied or re-pointed.
    pub policy: Option<Policy>,
    /// A plain sentence about what happened to the agent policy.
    pub notice: String,
}

/// What [`import_flow`] wrote.
#[derive(Debug, Clone)]
pub struct ImportedFlow {
    /// The slot the flow was written to (the named slot for a new import, or
    /// the existing flow's slot when `replace` replaced one).
    pub source: FlowRef,
    /// The imported flow's identity, equal to its `Workflow.name`.
    pub id: String,
    /// The file the flow was written to.
    pub path: PathBuf,
    /// The graph as written.
    pub workflow: Workflow,
    /// Whether an existing flow was replaced.
    pub replaced: bool,
    /// The existing agent policy carried forward (with its revision bumped)
    /// when replacing a flow that had one.
    pub policy: Option<Policy>,
    /// A plain sentence about policy handling when there is something to say.
    pub notice: Option<String>,
}

/// What [`delete_flow`] may remove besides the flow file.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct DeleteFlowOptions {
    /// Remove the agent policy file(s) that belong to the flow. Defaults to
    /// `false`: the flow file goes and the policy is reported as an orphan.
    pub remove_policy: bool,
}

/// What [`delete_flow`] removed or left behind.
#[derive(Debug, Clone)]
pub struct DeletedFlow {
    /// The slot the deleted flow occupied.
    pub source: FlowRef,
    /// The deleted flow's identity.
    pub id: String,
    /// The flow file that was removed.
    pub path: PathBuf,
    /// Agent policy files removed with the flow.
    pub removed_policy_files: Vec<PathBuf>,
    /// Agent policy files left in place for a person to clean up.
    pub left_policy_files: Vec<PathBuf>,
    /// Agent ids whose machine definitions may still be installed. Nothing in
    /// this crate touches the machine: removing those definitions is a
    /// separate explicit action.
    pub agents: Vec<String>,
    /// A plain sentence about the policy and machine definitions.
    pub notice: Option<String>,
}

/// Every run whose pin names `flow_id`.
///
/// A pin matches when the issue's `.scratch/<slug>/workflow.toml` parses to a
/// graph named `flow_id`, or a policy pinned in `.scratch/<slug>/agents/`
/// names it as its flow. The scan is read-only and ignores everything outside
/// `repo_root/.scratch/`.
///
/// # Errors
///
/// Returns [`Error::Io`] when `.scratch/` exists but cannot be read.
pub fn pinning_runs(repo_root: impl AsRef<Path>, flow_id: &str) -> Result<Vec<PinnedRun>> {
    let repo_root = repo_root.as_ref();
    let scratch = repo_root.join(".scratch");
    let read = match fs::read_dir(&scratch) {
        Ok(read) => read,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(Error::io(&scratch, error)),
    };
    let mut runs = Vec::new();
    for item in read {
        let item = item.map_err(|error| Error::io(&scratch, error))?;
        let issue = item.path();
        if !issue.is_dir() {
            continue;
        }
        let Some(id) = issue
            .file_name()
            .and_then(|name| name.to_str())
            .map(str::to_owned)
        else {
            continue;
        };
        if !pin_names_flow(&issue, flow_id) {
            continue;
        }
        runs.push(PinnedRun {
            issue: issue.clone(),
            id,
            status: run_status(&item.path().join("run.md")),
        });
    }
    runs.sort_by(|left, right| left.issue.cmp(&right.issue));
    Ok(runs)
}

/// Whether one issue folder's pinned workflow or pinned policy names `flow_id`.
fn pin_names_flow(issue: &Path, flow_id: &str) -> bool {
    if let Ok(workflow) = Workflow::read(layout::pinned_workflow(issue))
        && workflow.name == flow_id
    {
        return true;
    }
    let folder = layout::pinned_agents_dir(issue);
    let Ok(read) = fs::read_dir(&folder) else {
        return false;
    };
    for item in read.flatten() {
        let path = item.path();
        if path.is_dir() || !path.to_string_lossy().ends_with(".toml") {
            continue;
        }
        if Policy::read(&path).is_ok_and(|policy| policy.flow == flow_id) {
            return true;
        }
    }
    false
}

/// The `status` recorded in a `run.md`, when it can be read.
fn run_status(path: &Path) -> Option<String> {
    let document = Document::read(path).ok()?;
    document
        .front
        .get("status")
        .map(str::trim)
        .filter(|status| !status.is_empty())
        .map(str::to_owned)
}

/// The parsed agent policy files under `.flow/agents/` whose `flow` is
/// `flow_id`, sorted by path.
///
/// A malformed or unreadable policy file cannot name a flow, so it is not
/// returned here (discovery already reports it as a repository note). The
/// lifecycle UI uses this read-only list to name the policy files and agents a
/// delete would leave or remove; nothing here writes.
///
/// # Errors
///
/// Returns [`Error::Io`] when `.flow/agents/` exists but cannot be read.
pub fn flow_policies(repo_root: impl AsRef<Path>, flow_id: &str) -> Result<Vec<(PathBuf, Policy)>> {
    policies_for_flow(repo_root.as_ref(), flow_id)
}

/// The parsed agent policy files under `.flow/agents/` whose `flow` is
/// `flow_id`, sorted by path.
///
/// A malformed or unreadable policy file cannot name a flow, so it is not
/// returned here (discovery already reports it as a repository note).
fn policies_for_flow(repo_root: &Path, flow_id: &str) -> Result<Vec<(PathBuf, Policy)>> {
    let folder = layout::agents_dir(repo_root);
    let read = match fs::read_dir(&folder) {
        Ok(read) => read,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) if error.kind() == std::io::ErrorKind::NotADirectory => return Ok(Vec::new()),
        Err(error) => return Err(Error::io(&folder, error)),
    };
    let mut policies = Vec::new();
    for item in read {
        let item = item.map_err(|error| Error::io(&folder, error))?;
        let path = item.path();
        if path.is_dir() || !path.to_string_lossy().ends_with(".toml") {
            continue;
        }
        let Ok(text) = fs::read_to_string(&path) else {
            continue;
        };
        let Ok(policy) = Policy::parse(&text) else {
            continue;
        };
        if policy.flow == flow_id {
            policies.push((path, policy));
        }
    }
    policies.sort_by(|left, right| left.0.cmp(&right.0));
    Ok(policies)
}

/// Find the entry occupying `source` in a discovered set.
fn lifecycle_entry(set: &FlowSet, source: &FlowRef, action: &str) -> Result<FlowEntry> {
    let entry = match source {
        FlowRef::Legacy => set.legacy(),
        FlowRef::Named(id) => set
            .entries()
            .iter()
            .find(|entry| entry.source == FlowRef::Named(id.clone())),
    };
    let Some(entry) = entry else {
        let label = match source {
            FlowRef::Legacy => layout::WORKFLOW_FILE.to_owned(),
            FlowRef::Named(id) => id.clone(),
        };
        return Err(Error::Flow(format!(
            "cannot {action}: no flow `{label}` in {}",
            layout::dir(set.repo_root()).display()
        )));
    };
    Ok(entry.clone())
}

/// Refuse a new named flow when the legacy flow's identity cannot be read.
fn refuse_unreadable_legacy(set: &FlowSet, action: &str) -> Result<()> {
    if let Some(legacy) = set.legacy()
        && legacy.id.is_none()
    {
        return Err(Error::Flow(format!(
            "cannot {action}: the legacy flow at {} cannot be read ({}), so its name cannot be \
             checked; fix or remove it first",
            legacy.path.display(),
            legacy
                .problem
                .as_deref()
                .unwrap_or("the flow has no problem recorded")
        )));
    }
    Ok(())
}

/// Rename a flow to `new_id`, moving its file and carrying its policy.
///
/// A named flow moves from `.flow/<old>.toml` to `.flow/<new_id>.toml`; the
/// legacy flow keeps its `.flow/workflow.toml` slot and changes the embedded
/// `Workflow.name` instead. The flow revision is bumped, and when the flow has
/// an agent policy the policy's `flow` field and revision are bumped with it
/// and the policy is validated against the renamed graph before anything is
/// written. The stored agent id is kept as it is: it is generated once and
/// never recomputed.
///
/// A policy that cannot be carried safely (a malformed policy shape, a policy
/// file whose name is not its agent id, two policies claiming the flow, or a
/// policy that no longer matches the flow's steps) refuses the rename before
/// any file changes. A failure while writing restores the files it had
/// changed, so the flow and its policy are never left as a half-written pair.
/// Existing run pins are immutable copies and are not touched.
///
/// # Errors
///
/// Returns [`Error::Flow`] for an unknown or broken flow, an invalid, reserved
/// or already-used id, an unreadable legacy flow, or a policy that cannot be
/// carried safely; [`Error::Io`] for a filesystem failure.
pub fn rename_flow(
    repo_root: impl AsRef<Path>,
    source: &FlowRef,
    new_id: &str,
) -> Result<RenamedFlow> {
    let repo_root = repo_root.as_ref();
    validate_id(new_id)?;
    let set = FlowSet::discover(repo_root)?;
    let entry = lifecycle_entry(&set, source, "rename the flow")?;
    let old_id = entry.id.clone().ok_or_else(|| {
        Error::Flow(format!(
            "cannot rename the flow at {}: its name cannot be read",
            entry.path.display()
        ))
    })?;
    if old_id == new_id {
        return Err(Error::Flow(format!(
            "flow `{old_id}` already has that name; choose a different id"
        )));
    }
    let Some(workflow) = entry.workflow.clone() else {
        return Err(Error::Flow(format!(
            "cannot rename flow `{old_id}`: {}",
            entry
                .problem
                .as_deref()
                .unwrap_or("the flow has no valid graph")
        )));
    };
    if let Some(existing) = set.flow(new_id) {
        return Err(Error::Flow(format!(
            "cannot rename flow `{old_id}` to `{new_id}`: a flow named `{new_id}` already exists \
             at {}",
            existing.path.display()
        )));
    }
    let target_source = match source {
        FlowRef::Legacy => FlowRef::Legacy,
        FlowRef::Named(_) => FlowRef::Named(new_id.to_owned()),
    };
    let target_path = flow_path(repo_root, &target_source);
    if matches!(target_source, FlowRef::Named(_)) && target_path.exists() {
        return Err(Error::Flow(format!(
            "cannot rename flow `{old_id}` to `{new_id}`: {} already exists",
            target_path.display()
        )));
    }

    let mut renamed = workflow;
    renamed.name = new_id.to_owned();
    renamed.revision = renamed.revision.saturating_add(1);
    renamed.validate()?;

    let mut policies = policies_for_flow(repo_root, &old_id)?;
    let new_name_policies = policies_for_flow(repo_root, new_id)?;
    if let Some((path, _)) = new_name_policies.first() {
        return Err(Error::Flow(format!(
            "cannot rename flow `{old_id}` to `{new_id}`: an agent policy at {} already names \
             flow `{new_id}`; move or remove that policy first",
            path.display()
        )));
    }
    if policies.len() > 1 {
        let paths: Vec<String> = policies
            .iter()
            .map(|(path, _)| path.display().to_string())
            .collect();
        return Err(Error::Flow(format!(
            "cannot rename flow `{old_id}`: two agent policies claim it ({}); keep one first",
            paths.join(" and ")
        )));
    }
    let carried: Option<(PathBuf, Policy)> = match policies.pop() {
        Some((path, mut policy)) => {
            let stem = path.file_stem().and_then(|stem| stem.to_str());
            if stem != Some(policy.agent.as_str()) {
                return Err(Error::Flow(format!(
                    "cannot rename flow `{old_id}`: its agent policy at {} is not named for \
                     agent `{}`; fix the policy file name first",
                    path.display(),
                    policy.agent
                )));
            }
            policy.flow = new_id.to_owned();
            policy.revision = renamed.revision;
            policy.validate(&renamed, new_id).map_err(|error| {
                Error::Flow(format!(
                    "cannot rename flow `{old_id}`: its agent policy at {} cannot be carried \
                     across the rename: {}",
                    path.display(),
                    policy_reason(error)
                ))
            })?;
            Some((path, policy))
        }
        None => None,
    };

    let flow_text = renamed.to_toml()?;
    let policy_text = match &carried {
        Some((_, policy)) => Some(policy.to_toml()?),
        None => None,
    };

    if matches!(target_source, FlowRef::Named(_)) {
        // Write the complete new file first (create-if-absent), then update
        // the policy, then remove the old file. Any failure rolls back what
        // this function wrote.
        write_new(&target_path, &flow_text, new_id)?;
        if let Some((policy_path, _)) = &carried {
            let previous = fs::read_to_string(policy_path).ok();
            let text = policy_text.as_deref().expect("policy text was rendered");
            if let Err(error) = crate::artifact::write_atomic(policy_path, text) {
                let _ = fs::remove_file(&target_path);
                return Err(error);
            }
            if let Err(error) = fs::remove_file(&entry.path) {
                if let Some(previous) = previous {
                    let _ = crate::artifact::write_atomic(policy_path, &previous);
                }
                let _ = fs::remove_file(&target_path);
                return Err(Error::io(&entry.path, error));
            }
        } else if let Err(error) = fs::remove_file(&entry.path) {
            let _ = fs::remove_file(&target_path);
            return Err(Error::io(&entry.path, error));
        }
    } else {
        // The legacy slot keeps its path: update the flow atomically and then
        // the policy, restoring the flow bytes if the policy write fails.
        let previous_flow =
            fs::read_to_string(&entry.path).map_err(|error| Error::io(&entry.path, error))?;
        crate::artifact::write_atomic(&entry.path, &flow_text)?;
        if let Some((policy_path, _)) = &carried {
            let text = policy_text.as_deref().expect("policy text was rendered");
            if let Err(error) = crate::artifact::write_atomic(policy_path, text) {
                let _ = crate::artifact::write_atomic(&entry.path, &previous_flow);
                return Err(error);
            }
        }
    }

    Ok(RenamedFlow {
        source: target_source,
        previous_id: old_id,
        id: new_id.to_owned(),
        path: target_path,
        workflow: renamed,
        policy: carried.map(|(_, policy)| policy),
    })
}

/// Duplicate a flow into a new named flow at `new_id`.
///
/// The new flow copies the source graph at revision 1 with its name changed to
/// `new_id`. The source's agent policy is never copied or re-pointed: when the
/// copied graph has harness steps, a fresh policy is proposed for the new flow
/// (`propose_policy`, assigning every harness step to a new agent id for this
/// flow and allowing the installed skills), and the graph is assigned that
/// agent; when it has no harness step, no policy is written. The notice in
/// [`DuplicatedFlow`] says which happened.
///
/// # Errors
///
/// Returns [`Error::Flow`] for an unknown or broken source flow, an invalid,
/// reserved or already-used id, or an unreadable legacy flow; [`Error::Io`]
/// for a filesystem failure.
pub fn duplicate_flow(
    repo_root: impl AsRef<Path>,
    source: &FlowRef,
    new_id: &str,
) -> Result<DuplicatedFlow> {
    let repo_root = repo_root.as_ref();
    validate_id(new_id)?;
    let set = FlowSet::discover(repo_root)?;
    let entry = lifecycle_entry(&set, source, "duplicate the flow")?;
    let old_id = entry.id.clone().ok_or_else(|| {
        Error::Flow(format!(
            "cannot duplicate the flow at {}: its name cannot be read",
            entry.path.display()
        ))
    })?;
    if old_id == new_id {
        return Err(Error::Flow(format!(
            "cannot duplicate flow `{old_id}` as itself; choose a new id"
        )));
    }
    let Some(workflow) = entry.workflow.clone() else {
        return Err(Error::Flow(format!(
            "cannot duplicate flow `{old_id}`: {}",
            entry
                .problem
                .as_deref()
                .unwrap_or("the flow has no valid graph")
        )));
    };
    refuse_unreadable_legacy(&set, &format!("duplicate flow `{old_id}` as `{new_id}`"))?;
    if let Some(existing) = set.flow(new_id) {
        return Err(Error::Flow(format!(
            "cannot duplicate flow `{old_id}` as `{new_id}`: a flow named `{new_id}` already \
             exists at {}",
            existing.path.display()
        )));
    }
    let target_path = flow_path(repo_root, &FlowRef::Named(new_id.to_owned()));
    if target_path.exists() {
        return Err(Error::Flow(format!(
            "cannot duplicate flow `{old_id}` as `{new_id}`: {} already exists",
            target_path.display()
        )));
    }

    let mut copy = workflow;
    copy.name = new_id.to_owned();
    copy.revision = 1;
    copy.validate()?;
    let (copy, policy) = match crate::isolation::propose_policy(repo_root, &copy) {
        Some(policy) => {
            crate::isolation::assign_flow_agent(&mut copy, &policy);
            (copy, Some(policy))
        }
        None => (copy, None),
    };
    let (created, policy, notice) = match policy {
        Some(policy) => {
            let created = crate::isolation::create_flow_with_policy(repo_root, &copy, &policy)?;
            let notice = format!(
                "the source flow's agent policy was not copied; a fresh policy for `{new_id}` was \
                 proposed with agent `{}`",
                policy.agent
            );
            (created.flow, Some(created.policy), notice)
        }
        None => {
            let created = create_flow(repo_root, &copy)?;
            (
                created,
                None,
                format!(
                    "no agent policy was created for `{new_id}` because the flow has no harness \
                     steps"
                ),
            )
        }
    };
    Ok(DuplicatedFlow {
        flow: created,
        policy,
        notice,
    })
}

/// Import a flow from validated TOML into a repository.
///
/// The text must parse and validate as a graph, pass the runtime-readiness
/// checks (`prepare`'s placeholder, zero-timeout and `produces`-collision
/// rules), and its `name` must be a valid, non-reserved flow id. A new import
/// writes `.flow/<id>.toml` at
/// revision 1. When a flow with that identity already exists, the import is
/// refused unless `replace` is `true`; a replace rewrites the existing flow's
/// own slot (legacy or named) at the next revision and carries an existing
/// agent policy forward only when it still matches the imported graph. A new
/// import never copies or creates an agent policy, and reports that clearly.
///
/// # Errors
///
/// Returns [`Error::Workflow`] when the TOML is not a valid graph, [`Error::Flow`]
/// for an invalid or reserved id, an existing flow without `replace`, an
/// unreadable legacy flow, or a policy that cannot be carried; [`Error::Io`]
/// for a filesystem failure.
pub fn import_flow(
    repo_root: impl AsRef<Path>,
    toml_text: &str,
    replace: bool,
) -> Result<ImportedFlow> {
    let repo_root = repo_root.as_ref();
    let parsed = Workflow::parse(toml_text)?;
    parsed.validate()?;
    crate::prepare::validate_runtime_readiness(&parsed, false)?;
    let id = parsed.name.clone();
    validate_id(&id)?;
    let set = FlowSet::discover(repo_root)?;

    if let Some(existing) = set.flow(&id) {
        if !replace {
            return Err(Error::Flow(format!(
                "flow `{id}` already exists at {}; pass replace to overwrite it",
                existing.path.display()
            )));
        }
        let source = existing.source.clone();
        let path = existing.path.clone();
        if path.exists() && path.is_dir() {
            return Err(Error::Flow(format!(
                "cannot replace flow `{id}`: {} is a directory",
                path.display()
            )));
        }
        let current = Workflow::read(&path).ok();
        let mut next = parsed;
        next.revision = current
            .as_ref()
            .map(|current| current.revision.saturating_add(1))
            .unwrap_or(1);
        next.validate()?;

        let mut policies = policies_for_flow(repo_root, &id)?;
        if policies.len() > 1 {
            let paths: Vec<String> = policies
                .iter()
                .map(|(path, _)| path.display().to_string())
                .collect();
            return Err(Error::Flow(format!(
                "cannot replace flow `{id}`: two agent policies claim it ({}); keep one first",
                paths.join(" and ")
            )));
        }
        let carried = match policies.pop() {
            Some((policy_path, mut policy)) => {
                let stem = policy_path.file_stem().and_then(|stem| stem.to_str());
                if stem != Some(policy.agent.as_str()) {
                    return Err(Error::Flow(format!(
                        "cannot replace flow `{id}`: its agent policy at {} is not named for \
                         agent `{}`; fix the policy file name first",
                        policy_path.display(),
                        policy.agent
                    )));
                }
                policy.revision = next.revision;
                policy.validate(&next, &id).map_err(|error| {
                    Error::Flow(format!(
                        "cannot replace flow `{id}`: its agent policy at {} does not match the \
                         imported flow: {}; remove isolation or edit the imported graph first",
                        policy_path.display(),
                        policy_reason(error)
                    ))
                })?;
                Some((policy_path, policy))
            }
            None => None,
        };

        let previous_flow = fs::read_to_string(&path).ok();
        let flow_text = next.to_toml()?;
        let policy_text = match &carried {
            Some((_, policy)) => Some(policy.to_toml()?),
            None => None,
        };
        crate::artifact::write_atomic(&path, &flow_text)?;
        if let Some((policy_path, _)) = &carried {
            let text = policy_text.as_deref().expect("policy text was rendered");
            if let Err(error) = crate::artifact::write_atomic(policy_path, text) {
                if let Some(previous) = previous_flow {
                    let _ = crate::artifact::write_atomic(&path, &previous);
                }
                return Err(error);
            }
        }
        let notice = match &carried {
            Some((policy_path, policy)) => Some(format!(
                "replaced flow `{id}`; its agent policy at {} was updated to revision {}",
                policy_path.display(),
                policy.revision
            )),
            None => None,
        };
        return Ok(ImportedFlow {
            source,
            id,
            path,
            workflow: next,
            replaced: true,
            policy: carried.map(|(_, policy)| policy),
            notice,
        });
    }

    refuse_unreadable_legacy(&set, &format!("import flow `{id}`"))?;
    let source = FlowRef::Named(id.clone());
    let path = flow_path(repo_root, &source);
    if path.exists() {
        return Err(Error::Flow(format!(
            "cannot import flow `{id}`: {} already exists",
            path.display()
        )));
    }
    let orphan_policies = policies_for_flow(repo_root, &id)?;
    if let Some((policy_path, _)) = orphan_policies.first() {
        return Err(Error::Flow(format!(
            "cannot import flow `{id}`: an agent policy at {} already names it; remove that \
             policy or choose another id",
            policy_path.display()
        )));
    }
    let mut workflow = parsed;
    workflow.revision = 1;
    workflow.validate()?;
    write_new(&path, &workflow.to_toml()?, &id)?;
    Ok(ImportedFlow {
        source,
        id: id.clone(),
        path,
        workflow,
        replaced: false,
        policy: None,
        notice: Some(format!(
            "imported flow `{id}` without an agent policy; assign one in the flow editor if the \
             flow has harness steps"
        )),
    })
}

/// Read a flow file exactly as it is on disk, for export.
///
/// This is the raw current TOML text, including its revision and comments; it
/// is never re-serialized.
///
/// # Errors
///
/// Returns [`Error::Io`] when the flow file cannot be read.
pub fn export_flow(repo_root: impl AsRef<Path>, source: &FlowRef) -> Result<String> {
    let path = flow_path(repo_root, source);
    fs::read_to_string(&path).map_err(|error| Error::io(&path, error))
}

/// Delete a flow file, refusing while any run pins its identity.
///
/// The flow's file is removed only after checking every issue folder under
/// `.scratch/`: a run that pinned this flow (by graph name or pinned policy)
/// blocks the delete and is named in the refusal. When the flow has an agent
/// policy, the policy file is removed only when `options.remove_policy` is
/// set; otherwise it is left in place and reported as an orphan. Machine
/// definitions are never uninstalled here: agent ids are reported so the app
/// can offer that as a separate explicit action.
///
/// # Errors
///
/// Returns [`Error::Flow`] for an unknown flow, an unreadable legacy flow, or
/// pinning runs; [`Error::Io`] for a filesystem failure.
pub fn delete_flow(
    repo_root: impl AsRef<Path>,
    source: &FlowRef,
    options: DeleteFlowOptions,
) -> Result<DeletedFlow> {
    let repo_root = repo_root.as_ref();
    let set = FlowSet::discover(repo_root)?;
    let entry = lifecycle_entry(&set, source, "delete the flow")?;
    let id = entry.id.clone().ok_or_else(|| {
        Error::Flow(format!(
            "cannot delete the legacy flow at {}: its name cannot be read, so its pinning runs \
             cannot be checked; fix or remove it manually",
            entry.path.display()
        ))
    })?;
    let pins = pinning_runs(repo_root, &id)?;
    if !pins.is_empty() {
        let names: Vec<String> = pins.iter().map(PinnedRun::label).collect();
        return Err(Error::Flow(format!(
            "cannot delete flow `{id}`: {} run(s) pin it ({}); pinned copies are immutable, so \
             the flow stays while those runs do",
            pins.len(),
            names.join(", ")
        )));
    }

    let policies = policies_for_flow(repo_root, &id)?;
    let agents: Vec<String> = policies
        .iter()
        .map(|(_, policy)| policy.agent.clone())
        .collect();
    let policy_paths: Vec<PathBuf> = policies.iter().map(|(path, _)| path.clone()).collect();

    let mut removed_policy_files = Vec::new();
    let mut previous_policies: Vec<(PathBuf, String)> = Vec::new();
    if options.remove_policy {
        for path in &policy_paths {
            let previous = match fs::read_to_string(path) {
                Ok(text) => text,
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
                Err(error) => {
                    restore_policies(&previous_policies);
                    return Err(Error::io(path, error));
                }
            };
            if let Err(error) = fs::remove_file(path) {
                restore_policies(&previous_policies);
                return Err(Error::io(path, error));
            }
            previous_policies.push((path.clone(), previous));
            removed_policy_files.push(path.clone());
        }
    }
    if let Err(error) = fs::remove_file(&entry.path) {
        restore_policies(&previous_policies);
        return Err(Error::io(&entry.path, error));
    }

    let left_policy_files = if options.remove_policy {
        Vec::new()
    } else {
        policy_paths
    };
    let notice = if !agents.is_empty() {
        if options.remove_policy {
            Some(format!(
                "removed flow `{id}` and its agent policy; machine agent definitions for {} \
                 were not uninstalled and may still be installed on this machine",
                agents
                    .iter()
                    .map(|agent| format!("`{agent}`"))
                    .collect::<Vec<_>>()
                    .join(", ")
            ))
        } else if left_policy_files.len() > 1 {
            Some(format!(
                "removed flow `{id}`; its agent policies at {} were left in place as orphans, and \
                 machine definitions for {} may still be installed",
                left_policy_files
                    .iter()
                    .map(|path| path.display().to_string())
                    .collect::<Vec<_>>()
                    .join(", "),
                agents
                    .iter()
                    .map(|agent| format!("`{agent}`"))
                    .collect::<Vec<_>>()
                    .join(", ")
            ))
        } else {
            Some(format!(
                "removed flow `{id}`; its agent policy at {} was left in place as an orphan, and \
                 machine definitions for {} may still be installed",
                left_policy_files
                    .first()
                    .map(|path| path.display().to_string())
                    .unwrap_or_else(|| layout::agents_dir(repo_root).display().to_string()),
                agents
                    .iter()
                    .map(|agent| format!("`{agent}`"))
                    .collect::<Vec<_>>()
                    .join(", ")
            ))
        }
    } else {
        None
    };

    Ok(DeletedFlow {
        source: entry.source,
        id,
        path: entry.path,
        removed_policy_files,
        left_policy_files,
        agents,
        notice,
    })
}

/// Restore policy files removed by a failed delete.
fn restore_policies(previous: &[(PathBuf, String)]) {
    for (path, text) in previous {
        let _ = crate::artifact::write_atomic(path, text);
    }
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

#[cfg(test)]
mod lifecycle_tests {
    use super::*;
    use crate::isolation::{Policy, policy_path};
    use crate::test_support::TempDir;

    const AGENT: &str = "warp-flow-demo-flow-7f3a01";
    const OTHER_AGENT: &str = "warp-flow-demo-flow-7f3a02";

    fn with_agent(name: &str, revision: u32, agent: &str) -> String {
        format!(
            r#"schema = 3
name = "{name}"
revision = {revision}

[[step]]
id = "code"
kind = "harness"
skill = "code"
agent = "{agent}"

[[step]]
id = "review"
kind = "harness"
skill = "review"
agent = "{agent}"

[[step]]
id = "check"
kind = "gate"
command = "true"
depends_on = ["review"]
"#
        )
    }

    fn gate_only(name: &str, revision: u32) -> String {
        format!(
            r#"schema = 3
name = "{name}"
revision = {revision}

[[step]]
id = "check"
kind = "gate"
command = "true"
"#
        )
    }

    fn write_file(root: &Path, source: &FlowRef, text: &str) -> PathBuf {
        let path = flow_path(root, source);
        fs::create_dir_all(path.parent().expect("flow folder")).expect("create flow folder");
        fs::write(&path, text).expect("write flow");
        path
    }

    fn seed_policy(root: &Path, flow: &str, agent: &str, steps: &[&str]) -> PathBuf {
        let mut policy = Policy::base(flow, agent, steps.iter().map(|s| (*s).to_owned()).collect());
        policy.revision = 1;
        let path = policy_path(root, agent);
        fs::create_dir_all(path.parent().expect("agents folder")).expect("agents folder");
        fs::write(&path, policy.to_toml().expect("policy toml")).expect("write policy");
        path
    }

    fn seed_run_pin(root: &Path, issue: &str, name: &str, text: &str) {
        let dir = root.join(".scratch").join(issue);
        fs::create_dir_all(&dir).expect("issue folder");
        fs::write(layout::pinned_workflow(&dir), text.replace("{name}", name))
            .expect("pin workflow");
    }

    #[test]
    fn renaming_a_named_flow_moves_it_and_carries_its_policy() {
        let dir = TempDir::new();
        let root = dir.path();
        let old = write_file(
            root,
            &FlowRef::Named("build".into()),
            &with_agent("build", 4, AGENT),
        );
        let policy_file = seed_policy(root, "build", AGENT, &["code", "review"]);
        // An existing run pins the old flow before the rename.
        let pinned_dir = root.join(".scratch/demo");
        fs::create_dir_all(&pinned_dir).expect("issue folder");
        let pinned = layout::pinned_workflow(&pinned_dir);
        fs::write(&pinned, fs::read_to_string(&old).expect("old text")).expect("pin");
        let pinned_before = fs::read(&pinned).expect("pin bytes");

        let renamed = rename_flow(root, &FlowRef::Named("build".into()), "ship").expect("rename");
        assert_eq!(renamed.source, FlowRef::Named("ship".into()));
        assert_eq!(renamed.previous_id, "build");
        assert_eq!(renamed.id, "ship");
        assert_eq!(
            renamed.path,
            flow_path(root, &FlowRef::Named("ship".into()))
        );
        assert!(!old.exists(), "the old file is moved");
        assert_eq!(renamed.workflow.name, "ship");
        assert_eq!(renamed.workflow.revision, 5);
        let policy = renamed.policy.expect("policy carried");
        assert_eq!(policy.flow, "ship");
        assert_eq!(policy.agent, AGENT, "the stored agent id is kept");
        assert_eq!(policy.revision, 5);
        assert_eq!(policy.steps, vec!["code", "review"]);
        let on_disk_policy = Policy::read(&policy_file).expect("policy reads");
        assert_eq!(on_disk_policy, policy);
        let on_disk = Workflow::read(&renamed.path).expect("flow reads");
        assert_eq!(on_disk.name, "ship");
        assert_eq!(on_disk.revision, 5);
        assert_eq!(
            fs::read(&pinned).expect("pin bytes"),
            pinned_before,
            "an existing run pin is untouched"
        );
        let set = FlowSet::discover(root).expect("discover");
        assert_eq!(set.entries().len(), 1);
        assert!(set.entries()[0].is_valid());
        assert!(set.entries()[0].policy.is_some());
    }

    #[test]
    fn renaming_the_legacy_flow_keeps_its_slot_and_carries_its_policy() {
        let dir = TempDir::new();
        let root = dir.path();
        let path = write_file(root, &FlowRef::Legacy, &with_agent("implement", 2, AGENT));
        seed_policy(root, "implement", AGENT, &["code", "review"]);

        let renamed = rename_flow(root, &FlowRef::Legacy, "build").expect("rename");
        assert_eq!(renamed.source, FlowRef::Legacy);
        assert_eq!(renamed.path, path);
        assert_eq!(renamed.id, "build");
        assert_eq!(renamed.workflow.name, "build");
        assert_eq!(renamed.workflow.revision, 3);
        let policy = renamed.policy.expect("policy");
        assert_eq!(policy.flow, "build");
        assert_eq!(policy.agent, AGENT);
        assert_eq!(policy.revision, 3);
        assert!(path.exists(), "the legacy file stays in its slot");
        assert_eq!(
            Policy::read(policy_path(root, AGENT)).expect("policy").flow,
            "build"
        );
    }

    #[test]
    fn renaming_refuses_bad_targets_and_unusable_policies_without_touching_files() {
        let dir = TempDir::new();
        let root = dir.path();
        let old = write_file(
            root,
            &FlowRef::Named("build".into()),
            &with_agent("build", 1, AGENT),
        );
        let policy_file = seed_policy(root, "build", AGENT, &["code", "review"]);
        write_file(
            root,
            &FlowRef::Named("taken".into()),
            &gate_only("taken", 1),
        );
        let old_before = fs::read_to_string(&old).expect("old text");
        let policy_before = fs::read_to_string(&policy_file).expect("policy text");

        for (target, needle) in [
            ("Bad_Name", "lowercase"),
            ("workflow", "reserved"),
            ("build", "already"),
            ("taken", "already exists"),
        ] {
            let error = rename_flow(root, &FlowRef::Named("build".into()), target)
                .expect_err("bad target is refused");
            assert!(error.to_string().contains(needle), "{target}: {error}");
        }

        // A policy whose steps no longer match the graph cannot be carried.
        let broken = Policy::read(&policy_file).expect("policy");
        let mut broken = broken;
        broken.steps = vec!["code".into()];
        crate::artifact::write_atomic(&policy_file, &broken.to_toml().expect("toml"))
            .expect("write");
        let error = rename_flow(root, &FlowRef::Named("build".into()), "ship")
            .expect_err("a broken policy refuses the rename");
        assert!(error.to_string().contains("cannot be carried"), "{error}");
        assert_eq!(fs::read_to_string(&old).expect("old text"), old_before);
        assert_eq!(Policy::read(&policy_file).expect("policy").agent, AGENT);

        // A policy file named for another agent cannot be carried either.
        crate::artifact::write_atomic(&policy_file, &policy_before).expect("restore");
        let wrong = policy_path(root, OTHER_AGENT);
        fs::copy(&policy_file, &wrong).expect("copy policy");
        fs::remove_file(&policy_file).expect("remove original policy");
        let error = rename_flow(root, &FlowRef::Named("build".into()), "ship")
            .expect_err("a wrong file name refuses the rename");
        assert!(error.to_string().contains("not named for"), "{error}");
        assert!(old.exists());
    }

    #[test]
    fn renaming_refuses_when_two_policies_claim_the_flow() {
        let dir = TempDir::new();
        let root = dir.path();
        write_file(
            root,
            &FlowRef::Named("build".into()),
            &with_agent("build", 1, AGENT),
        );
        seed_policy(root, "build", AGENT, &["code", "review"]);
        // A second policy naming the flow under an id-shaped agent file name.
        let other = "warp-flow-demo-build-abcdef";
        let mut policy = Policy::base("build", other, vec!["code".into(), "review".into()]);
        policy.revision = 1;
        let path = policy_path(root, other);
        fs::write(&path, policy.to_toml().expect("toml")).expect("write");
        let error = rename_flow(root, &FlowRef::Named("build".into()), "ship")
            .expect_err("two policies refuse");
        assert!(error.to_string().contains("two agent policies"), "{error}");
        assert!(flow_path(root, &FlowRef::Named("build".into())).exists());
    }

    #[test]
    fn duplicating_a_flow_proposes_a_fresh_policy_and_never_copies_the_old_one() {
        let dir = TempDir::new();
        let root = dir.path();
        let source = write_file(
            root,
            &FlowRef::Named("build".into()),
            &with_agent("build", 3, AGENT),
        );
        let source_policy = seed_policy(root, "build", AGENT, &["code", "review"]);
        let before = fs::read_to_string(&source_policy).expect("policy text");

        let copy =
            duplicate_flow(root, &FlowRef::Named("build".into()), "ship").expect("duplicate");
        assert_eq!(copy.flow.source, FlowRef::Named("ship".into()));
        assert_eq!(copy.flow.id, "ship");
        assert_eq!(
            copy.flow.path,
            flow_path(root, &FlowRef::Named("ship".into()))
        );
        assert_eq!(copy.flow.workflow.name, "ship");
        assert_eq!(copy.flow.workflow.revision, 1);
        let policy = copy.policy.expect("fresh policy proposed");
        assert_eq!(policy.flow, "ship");
        assert_eq!(policy.agent, crate::isolation::new_agent_id(root, "ship"));
        assert_ne!(policy.agent, AGENT);
        assert_eq!(policy.revision, 1);
        assert_eq!(policy.steps, vec!["code", "review"]);
        assert_eq!(policy.skills, vec!["*".to_owned()]);
        assert!(copy.notice.contains("not copied"));
        assert!(copy.notice.contains("fresh policy"));
        let copied = Workflow::read(&copy.flow.path).expect("copy");
        for step in copied
            .steps
            .iter()
            .filter(|step| step.kind == crate::graph::StepKind::Harness)
        {
            assert_eq!(step.declared_agent(), Some(policy.agent.as_str()));
        }
        assert_eq!(fs::read_to_string(&source_policy).expect("policy"), before);
        assert_eq!(Workflow::read(&source).expect("source").revision, 3);
        let set = FlowSet::discover(root).expect("discover");
        assert_eq!(set.entries().len(), 2);
        assert!(set.entries().iter().all(FlowEntry::is_valid));
        assert_eq!(
            set.flow("ship").expect("copy").policy.as_ref(),
            Some(&policy)
        );
    }

    #[test]
    fn duplicating_a_gate_only_flow_reports_that_no_policy_was_created() {
        let dir = TempDir::new();
        let root = dir.path();
        write_file(
            root,
            &FlowRef::Named("build".into()),
            &gate_only("build", 2),
        );
        let copy =
            duplicate_flow(root, &FlowRef::Named("build".into()), "ship").expect("duplicate");
        assert!(copy.policy.is_none());
        assert!(copy.notice.contains("no agent policy"));
        assert!(
            !layout::agents_dir(root).exists()
                || fs::read_dir(layout::agents_dir(root))
                    .expect("read")
                    .next()
                    .is_none()
        );
    }

    #[test]
    fn duplicating_refuses_bad_ids_and_existing_names() {
        let dir = TempDir::new();
        let root = dir.path();
        write_file(
            root,
            &FlowRef::Named("build".into()),
            &gate_only("build", 1),
        );
        write_file(
            root,
            &FlowRef::Named("taken".into()),
            &gate_only("taken", 1),
        );
        for (target, needle) in [
            ("Bad", "lowercase"),
            ("workflow", "reserved"),
            ("build", "as itself"),
            ("taken", "already exists"),
        ] {
            let error = duplicate_flow(root, &FlowRef::Named("build".into()), target)
                .expect_err("bad duplicate is refused");
            assert!(error.to_string().contains(needle), "{target}: {error}");
        }
    }

    #[test]
    fn import_writes_a_named_flow_at_revision_one_without_policy() {
        let dir = TempDir::new();
        let root = dir.path();
        let text = gate_only("imported", 9);
        let imported = import_flow(root, &text, false).expect("import");
        assert_eq!(imported.source, FlowRef::Named("imported".into()));
        assert_eq!(imported.id, "imported");
        assert_eq!(
            imported.path,
            flow_path(root, &FlowRef::Named("imported".into()))
        );
        assert!(!imported.replaced);
        assert_eq!(imported.workflow.revision, 1);
        assert!(imported.policy.is_none());
        assert!(
            imported
                .notice
                .as_deref()
                .is_some_and(|n| n.contains("without an agent policy"))
        );
        let on_disk = Workflow::read(&imported.path).expect("read");
        assert_eq!(on_disk.name, "imported");
        assert_eq!(on_disk.revision, 1);
        let set = FlowSet::discover(root).expect("discover");
        assert!(set.flow("imported").is_some_and(FlowEntry::is_valid));
        assert!(set.legacy().is_none(), "a new import uses the named slot");
    }

    #[test]
    fn import_rejects_invalid_toml_reserved_ids_and_overwrite_without_replace() {
        let dir = TempDir::new();
        let root = dir.path();
        assert!(import_flow(root, "not toml [", false).is_err());
        for (name, needle) in [("workflow", "reserved"), ("Bad_Name", "lowercase")] {
            let text = gate_only(name, 1);
            let error = import_flow(root, &text, false).expect_err("bad id refused");
            assert!(error.to_string().contains(needle), "{name}: {error}");
        }
        assert!(
            !layout::dir(root).exists()
                || fs::read_dir(layout::dir(root))
                    .expect("read")
                    .next()
                    .is_none()
        );
        let first = import_flow(root, &gate_only("alpha", 1), false).expect("import");
        let error = import_flow(root, &gate_only("alpha", 4), false).expect_err("no overwrite");
        assert!(error.to_string().contains("already exists"), "{error}");
        assert_eq!(Workflow::read(&first.path).expect("read").revision, 1);
    }

    #[test]
    fn import_replace_bumps_the_slot_and_carries_a_matching_policy() {
        let dir = TempDir::new();
        let root = dir.path();
        let legacy = write_file(root, &FlowRef::Legacy, &with_agent("implement", 3, AGENT));
        let policy_file = seed_policy(root, "implement", AGENT, &["code", "review"]);
        // The imported graph keeps the same agent assignment, so the policy
        // can be carried with its revision bumped.
        let imported =
            import_flow(root, &with_agent("implement", 99, AGENT), true).expect("replace");
        assert_eq!(imported.source, FlowRef::Legacy);
        assert!(imported.replaced);
        assert_eq!(imported.path, legacy);
        assert_eq!(imported.workflow.revision, 4);
        let policy = imported.policy.expect("policy carried");
        assert_eq!(policy.revision, 4);
        assert_eq!(policy.flow, "implement");
        assert_eq!(Policy::read(&policy_file).expect("policy").revision, 4);
        assert_eq!(Workflow::read(&legacy).expect("flow").revision, 4);

        // A policy that no longer matches refuses the replace and leaves the
        // flow and policy on disk exactly as they were.
        let flow_before = fs::read_to_string(&legacy).expect("flow text");
        let policy_before = fs::read_to_string(&policy_file).expect("policy text");
        let mismatched = with_agent("implement", 1, OTHER_AGENT);
        let error = import_flow(root, &mismatched, true).expect_err("mismatched policy");
        assert!(
            error
                .to_string()
                .contains("does not match the imported flow"),
            "{error}"
        );
        assert_eq!(fs::read_to_string(&legacy).expect("flow text"), flow_before);
        assert_eq!(
            fs::read_to_string(&policy_file).expect("policy text"),
            policy_before
        );
    }

    #[test]
    fn import_replace_without_a_policy_starts_at_the_next_revision_of_a_broken_file() {
        let dir = TempDir::new();
        let root = dir.path();
        let path = flow_path(root, &FlowRef::Named("alpha".into()));
        fs::create_dir_all(path.parent().expect("folder")).expect("folder");
        fs::write(&path, "not toml [").expect("broken file");
        let imported = import_flow(root, &gate_only("alpha", 7), true).expect("replace broken");
        assert_eq!(imported.source, FlowRef::Named("alpha".into()));
        assert!(imported.replaced);
        assert_eq!(imported.workflow.revision, 1);
        assert!(imported.policy.is_none());
        assert!(
            FlowSet::discover(root)
                .expect("discover")
                .flow("alpha")
                .is_some_and(FlowEntry::is_valid)
        );
    }

    #[test]
    fn import_refuses_an_orphan_policy_already_naming_the_id() {
        let dir = TempDir::new();
        let root = dir.path();
        seed_policy(root, "alpha", AGENT, &["code"]);
        let error = import_flow(root, &gate_only("alpha", 1), false).expect_err("orphan policy");
        assert!(error.to_string().contains("already names it"), "{error}");
        assert!(!flow_path(root, &FlowRef::Named("alpha".into())).exists());
    }

    #[test]
    fn import_refuses_placeholders_collisions_zero_timeouts_and_reserved_produces() {
        let dir = TempDir::new();
        let root = dir.path();
        let cases = [
            (
                "ph",
                "schema = 3\nname = \"ph\"\nrevision = 1\n\n[[step]]\n\
                 id = \"t\"\nkind = \"gate\"\ncommand = \"REPLACE: run tests\"\n"
                    .to_owned(),
                "REPLACE:",
                true,
            ),
            (
                "col",
                "schema = 3\nname = \"col\"\nrevision = 1\n\n[[step]]\nid = \"first\"\n\
                 kind = \"harness\"\nskill = \"code\"\nproduces = \"x.md\"\n\n[[step]]\n\
                 id = \"second\"\nkind = \"harness\"\nskill = \"review\"\nproduces = \"x.md\"\n"
                    .to_owned(),
                "both write",
                true,
            ),
            (
                "tmo",
                "schema = 3\nname = \"tmo\"\nrevision = 1\n\n[[step]]\nid = \"t\"\n\
                 kind = \"gate\"\ncommand = \"true\"\ntimeout_secs = 0\n"
                    .to_owned(),
                "timeout_secs = 0",
                true,
            ),
            (
                "res",
                "schema = 3\nname = \"res\"\nrevision = 1\n\n[[step]]\nid = \"s\"\n\
                 kind = \"summary\"\nproduces = \"workflow.toml\"\n"
                    .to_owned(),
                "workflow.toml",
                false,
            ),
        ];
        for (name, text, needle, validate_accepts) in cases {
            let parsed = Workflow::parse(&text).expect("parses");
            if validate_accepts {
                parsed.validate().expect("validate alone stays lenient");
            } else {
                parsed
                    .validate()
                    .expect_err("validate refuses reserved produces");
            }
            let error = import_flow(root, &text, false).expect_err("import refuses");
            assert!(error.to_string().contains(needle), "{name}: {error}");
            assert!(
                !flow_path(root, &FlowRef::Named(name.to_owned())).exists(),
                "a refused import writes nothing"
            );
        }
    }

    #[test]
    fn export_returns_the_raw_current_bytes_even_for_a_broken_flow() {
        let dir = TempDir::new();
        let root = dir.path();
        let raw = "# a hand-written comment\nnot valid toml [\n";
        let path = flow_path(root, &FlowRef::Named("broken".into()));
        fs::create_dir_all(path.parent().expect("folder")).expect("folder");
        fs::write(&path, raw).expect("write raw");
        let exported = export_flow(root, &FlowRef::Named("broken".into())).expect("export");
        assert_eq!(exported, raw);
        assert!(export_flow(root, &FlowRef::Named("missing".into())).is_err());
    }

    #[test]
    fn pinned_runs_are_listed_and_block_delete() {
        let dir = TempDir::new();
        let root = dir.path();
        let path = write_file(
            root,
            &FlowRef::Named("build".into()),
            &gate_only("build", 1),
        );
        seed_run_pin(root, "alpha", "build", &gate_only("{name}", 1));
        // A second pin names the flow through its pinned policy only.
        let beta = root.join(".scratch/beta");
        fs::create_dir_all(layout::pinned_agents_dir(&beta)).expect("agents");
        let policy = Policy::base("build", AGENT, vec!["code".into()]);
        fs::write(
            layout::pinned_policy(&beta, AGENT),
            policy.to_toml().expect("toml"),
        )
        .expect("pin policy");
        fs::write(beta.join("run.md"), "---\nstatus: paused\n---\n").expect("run.md");

        let pins = pinning_runs(root, "build").expect("pins");
        let ids: Vec<&str> = pins.iter().map(|pin| pin.id.as_str()).collect();
        assert_eq!(ids, vec!["alpha", "beta"]);
        assert_eq!(pins[1].status.as_deref(), Some("paused"));
        assert!(pins[1].label().contains("paused"));

        let error = delete_flow(
            root,
            &FlowRef::Named("build".into()),
            DeleteFlowOptions::default(),
        )
        .expect_err("pinned flow cannot be deleted");
        assert!(error.to_string().contains("pin"), "{error}");
        assert!(error.to_string().contains("alpha"), "{error}");
        assert!(error.to_string().contains("beta"), "{error}");
        assert!(path.exists(), "the flow is left in place");
    }

    #[test]
    fn deleting_leaves_the_policy_as_an_orphan_by_default_and_removes_it_on_request() {
        let dir = TempDir::new();
        let root = dir.path();
        let flow = write_file(
            root,
            &FlowRef::Named("build".into()),
            &with_agent("build", 1, AGENT),
        );
        let policy_file = seed_policy(root, "build", AGENT, &["code", "review"]);

        let deleted = delete_flow(
            root,
            &FlowRef::Named("build".into()),
            DeleteFlowOptions::default(),
        )
        .expect("delete");
        assert!(!flow.exists());
        assert_eq!(deleted.left_policy_files, vec![policy_file.clone()]);
        assert!(deleted.removed_policy_files.is_empty());
        assert_eq!(deleted.agents, vec![AGENT.to_owned()]);
        assert!(
            deleted
                .notice
                .as_deref()
                .is_some_and(|n| n.contains("orphan"))
        );
        assert!(
            policy_file.exists(),
            "the policy is left as a reported orphan"
        );

        // Recreate the flow and delete it with an explicit policy removal.
        write_file(
            root,
            &FlowRef::Named("build".into()),
            &with_agent("build", 1, AGENT),
        );
        let deleted = delete_flow(
            root,
            &FlowRef::Named("build".into()),
            DeleteFlowOptions {
                remove_policy: true,
            },
        )
        .expect("delete with policy");
        assert_eq!(deleted.removed_policy_files, vec![policy_file.clone()]);
        assert!(deleted.left_policy_files.is_empty());
        assert!(!policy_file.exists());
        assert!(
            deleted
                .notice
                .as_deref()
                .is_some_and(|n| n.contains("not uninstalled"))
        );
    }

    #[test]
    fn deleting_refuses_an_unreadable_legacy_flow_and_an_unknown_flow() {
        let dir = TempDir::new();
        let root = dir.path();
        fs::create_dir_all(layout::dir(root)).expect("flow folder");
        fs::write(layout::workflow_file(root), "not toml [").expect("broken legacy");
        let error = delete_flow(root, &FlowRef::Legacy, DeleteFlowOptions::default())
            .expect_err("broken legacy cannot check pins");
        assert!(error.to_string().contains("cannot be read"), "{error}");
        assert!(layout::workflow_file(root).exists());
        let error = delete_flow(
            root,
            &FlowRef::Named("missing".into()),
            DeleteFlowOptions::default(),
        )
        .expect_err("missing");
        assert!(error.to_string().contains("no flow"), "{error}");
    }
}
