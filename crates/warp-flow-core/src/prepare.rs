//! One way to prepare a run from an issue folder.
//!
//! The CLI and the app's host start a run the same way: open the repository,
//! read the issue's `workflow.toml`, check the skills its steps name, read the
//! issue's tasks, and only then contact a harness. This module owns that
//! sequence once so the two drivers cannot drift (S4a).
//!
//! A repository may hold several flows in `.flow/` (ADR-0028): the legacy
//! `<repo>/.flow/workflow.toml` default and named `<repo>/.flow/<id>.toml`
//! files. A workflow carries its gate steps' commands and its merge step's
//! policy, so there is no second file to read and no cross-file name to
//! reconcile.
//!
//! A flow belongs to the repository and revises in place; a run copies the flow
//! it starts on into its issue folder. The issue's pinned copy is what a run
//! reads, so a flow edited mid-run never reaches a run that already started. An
//! existing `<issue>/workflow.toml` always wins: an explicit flow selection is
//! resolved only while the issue is unpinned, and a selection naming another
//! flow is refused rather than switching a pinned run. When an issue folder
//! carries no copy, [`prepare_with_flow`] resolves the selected flow, else the
//! legacy default, else a sole flow, and refuses an ambiguous or broken choice
//! without falling back; [`prepare`] uses the same default rule with no
//! selection.
//!
//! A run also refuses to start on a working tree that is dirty outside the
//! issue folder: the engine owns the issue folder and commits only that folder,
//! while any other uncommitted change would make the merge queue refuse its own
//! run later (decision 13).

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use crate::artifact::{Document, Issue};
use crate::control::Control;
use crate::flows::{FlowRef, FlowSet};
use crate::graph::Workflow;
use crate::harness::Harness;
use crate::isolation::Policy;
use crate::layout;
use crate::run::{LogSink, ResumeReason, Runner, RunnerConfig};
use crate::worktree::Repo;
use crate::{Error, Result, skill};

/// Where a prepared run's workflow came from.
///
/// The issue folder's pinned copy at `<issue>/workflow.toml` always wins; it is
/// not a repository slot, so a pinned run records [`FlowSource::Pinned`]. Only
/// an unpinned issue resolves a repository flow, either the legacy default or a
/// named flow (ADR-0028).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FlowSource {
    /// The issue folder's own pinned copy. The run reads only that copy.
    Pinned,
    /// A repository flow in `<repo>/.flow/`: the legacy default slot or a named
    /// flow.
    Repository(FlowRef),
}

impl FlowSource {
    /// Whether the workflow is the issue's pinned copy.
    pub fn is_pinned(&self) -> bool {
        matches!(self, Self::Pinned)
    }

    /// The repository slot the workflow came from, or `None` for a pinned copy.
    pub fn flow_ref(&self) -> Option<&FlowRef> {
        match self {
            Self::Pinned => None,
            Self::Repository(flow) => Some(flow),
        }
    }
}

/// Everything a run needs before it may contact a harness.
///
/// [`Prepared::config`] turns it into a [`RunnerConfig`]; a caller that already
/// has a configured log sink and control uses that, and a caller that starts a
/// run from the CLI can just call [`Prepared::runner`].
#[derive(Debug)]
pub struct Prepared {
    /// The issue folder (`.scratch/<feature-slug>`).
    pub issue: PathBuf,
    /// The repository the run drives.
    pub repo: Repo,
    /// The workflow this run's issue folder carries.
    pub workflow: Workflow,
    /// The resolved flow's identity: a named flow's id, the legacy flow's
    /// embedded `Workflow.name`, or a pinned copy's embedded name. For a named
    /// flow this equals `workflow.name`.
    pub flow_id: String,
    /// The flow's agent policy, when one is committed for it or already
    /// pinned into the issue folder. A run pins it beside its `workflow.toml`
    /// and records it in `run.md`.
    pub policy: Option<Policy>,
    /// Where the workflow came from: the issue's pinned copy or a repository
    /// flow slot.
    pub flow_source: FlowSource,
    /// The file the workflow was read from: the issue's pinned copy, or the
    /// repository flow when the folder carries none.
    pub workflow_path: PathBuf,
    /// The issue's tasks as they stand at preparation time.
    pub state: Issue,
    /// The issue's title: `spec.md`'s first heading, else the folder name.
    pub title: String,
}

/// Read and validate everything a run needs, using the default flow.
///
/// An existing `<issue>/workflow.toml` pin always wins. For an unpinned issue
/// this is [`prepare_with_flow`] with no explicit selection: the legacy flow is
/// the default, else a sole flow, else multiple named flows are refused.
///
/// # Errors
///
/// The same as [`prepare_with_flow`].
pub fn prepare(issue: &Path) -> Result<Prepared> {
    prepare_with_flow(issue, None)
}

/// Read and validate everything a run needs for an issue, without contacting a
/// harness, selecting `flow` for an unpinned issue.
///
/// `flow` names a flow identity: a named flow's id, or the legacy flow's
/// embedded `Workflow.name`. An existing `<issue>/workflow.toml` pin always
/// wins; a selection naming a different flow is refused and the pin is left
/// untouched, while a selection matching the pinned workflow's name is a
/// no-op. On an unpinned issue the selection resolves through [`crate::flows`]:
/// an explicit selection wins, else the legacy default, else a sole flow, else
/// the repository is ambiguous and refused. A broken or unknown chosen flow is
/// an error; preparation never falls back to another flow. `flow = None`
/// applies the default rule alone.
///
/// Whether the run is pinned or not, the checks after resolution are the same:
/// the graph is validated, at least one step is enabled, the issue's tasks are
/// read and every enabled harness step's skill must ship.
///
/// # Errors
///
/// Returns [`Error::Flow`] when `flow` is unknown, ambiguous, broken, or names
/// a different flow than an existing pin; [`Error::Run`] when `issue` is not
/// inside a git repository, when the issue folder cannot be read, or when the
/// workflow has no enabled step; the workflow's own parse and validation errors
/// come from [`Workflow::read`] and [`Workflow::validate`].
pub fn prepare_with_flow(issue: &Path, flow: Option<&str>) -> Result<Prepared> {
    // Everything a run needs is validated before the harness is contacted, so
    // a bad workflow cannot leave a session behind.
    let repo = Repo::open(issue)?;
    // A run commits its record and merges only on `main`; refusing any other
    // checkout here, before a flow is resolved or a host is contacted, keeps
    // sessions from being spent on work whose commit points would be skipped.
    require_main_checkout(&repo.root)?;
    // A tampered pin is refused before its bytes are read as a graph: the
    // record and the pin stay untouched for a person (ADR-0031).
    verify_recorded_pin(issue)?;
    let had_pin = issue.join("workflow.toml").is_file();
    let ResolvedSource {
        workflow,
        flow_id,
        policy,
        flow_source,
        workflow_path,
    } = resolve_source(issue, &repo.root, flow)?;
    workflow.validate()?;
    validate_runtime_readiness(&workflow, had_pin)?;
    // A workflow with nothing switched on would start and immediately succeed
    // without doing anything, which is the worst way to learn every step is off.
    if !workflow.has_enabled_step() {
        return Err(Error::Run(format!(
            "{} has no enabled step; enable one in the flow editor (Repositories › Open flows)",
            workflow_path.display()
        )));
    }
    let state = Issue::open(issue)?;
    check_skills(&workflow)?;
    Ok(Prepared {
        issue: issue.to_path_buf(),
        title: title_of(issue),
        repo,
        workflow,
        flow_id,
        policy,
        flow_source,
        workflow_path,
        state,
    })
}

/// The `run.md` field recording the SHA-256 of the pinned `workflow.toml`.
pub(crate) const PIN_HASH_KEY: &str = "pin_hash";

/// The `run.md` field recording the pinned policy's content hash.
pub(crate) const POLICY_HASH_KEY: &str = "policy_hash";

/// Verify the pin digests a run's `run.md` records against the files currently
/// pinned in the issue folder (ADR-0031).
///
/// A legacy record without either digest is accepted; its next engine write
/// records them. A digest that does not match is a refusal naming the file,
/// and nothing is written: the record and the pin are left for a person.
pub(crate) fn verify_pin_hashes(issue: &Path, document: &Document) -> Result<()> {
    let recorded_pin = document
        .front
        .get(PIN_HASH_KEY)
        .map(str::trim)
        .filter(|value| !value.is_empty());
    let recorded_policy = document
        .front
        .get(POLICY_HASH_KEY)
        .map(str::trim)
        .filter(|value| !value.is_empty());
    if recorded_pin.is_none() && recorded_policy.is_none() {
        return Ok(());
    }
    let run_path = issue.join("run.md");
    if let Some(recorded) = recorded_pin {
        let pin = layout::pinned_workflow(issue);
        let bytes = fs::read(&pin).map_err(|error| {
            if error.kind() == std::io::ErrorKind::NotFound {
                Error::Run(format!(
                    "the pinned workflow `{}` recorded by `{}` is missing, so its `pin_hash` \
                     cannot be verified; restore the pin or start a new run",
                    pin.display(),
                    run_path.display()
                ))
            } else {
                Error::io(&pin, error)
            }
        })?;
        let actual = crate::hash::sha256_hex(&bytes);
        if actual != recorded.to_ascii_lowercase() {
            return Err(Error::Run(format!(
                "the pinned workflow `{}` does not match the `pin_hash` recorded in `{}` \
                 (recorded `{recorded}`, now `{actual}`); the pin was changed after the run \
                 started — restore it or start a new run",
                pin.display(),
                run_path.display()
            )));
        }
    }
    if let Some(recorded) = recorded_policy {
        let expected_agent = document
            .front
            .get("policy")
            .and_then(|value| value.split('@').next())
            .map(str::trim)
            .filter(|agent| !agent.is_empty());
        let pinned = pinned_policy_state(issue, expected_agent)?;
        let Some((path, actual)) = pinned else {
            return Err(Error::Run(format!(
                "`{}` records `policy_hash: {recorded}` but no agent policy is pinned under \
                 `{}`; restore the pinned policy or start a new run",
                run_path.display(),
                layout::pinned_agents_dir(issue).display()
            )));
        };
        if actual != recorded.to_ascii_lowercase() {
            return Err(Error::Run(format!(
                "the pinned agent policy `{}` does not match the `policy_hash` recorded in `{}` \
                 (recorded `{recorded}`, now `{actual}`); the pin was changed after the run \
                 started — restore it or start a new run",
                path.display(),
                run_path.display()
            )));
        }
    }
    Ok(())
}

/// Verify the hashes a `run.md` at `issue` records, when the file exists.
fn verify_recorded_pin(issue: &Path) -> Result<()> {
    let run_path = issue.join("run.md");
    let text = match fs::read_to_string(&run_path) {
        Ok(text) => text,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(Error::io(&run_path, error)),
    };
    let document = Document::parse(&text).map_err(|error| error.at_path(&run_path))?;
    verify_pin_hashes(issue, &document)
}

/// The SHA-256 hex digest of the pinned `workflow.toml`, when it exists.
pub(crate) fn pinned_workflow_hash(issue: &Path) -> Result<Option<String>> {
    let pin = layout::pinned_workflow(issue);
    match fs::read(&pin) {
        Ok(bytes) => Ok(Some(crate::hash::sha256_hex(&bytes))),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(Error::io(&pin, error)),
    }
}

/// The pinned policy's content hash when the expected policy file exists.
///
/// Used when writing `run.md`; a runner without a pinned policy file (a
/// synthetic unit-test runner) simply records none.
pub(crate) fn pinned_policy_hash_for_write(
    issue: &Path,
    agent: Option<&str>,
) -> Result<Option<String>> {
    let Some(agent) = agent else {
        return Ok(None);
    };
    let path = layout::pinned_policy(issue, agent);
    if !path.is_file() {
        return Ok(None);
    }
    let policy = Policy::read(&path)?;
    Ok(Some(policy.content_hash()))
}

/// The pinned policy for `expected_agent` (or the single pinned policy when no
/// agent is named), with its content hash and path.
fn pinned_policy_state(
    issue: &Path,
    expected_agent: Option<&str>,
) -> Result<Option<(PathBuf, String)>> {
    if let Some(agent) = expected_agent {
        let path = layout::pinned_policy(issue, agent);
        match fs::metadata(&path) {
            Ok(metadata) if metadata.is_file() => {
                let policy = Policy::read(&path)?;
                return Ok(Some((path, policy.content_hash())));
            }
            Ok(_) => {
                return Err(Error::Run(format!(
                    "the pinned agent policy `{}` is not a file",
                    path.display()
                )));
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                return Err(Error::Run(format!(
                    "the pinned agent policy `{}` is missing; restore it or start a new run",
                    path.display()
                )));
            }
            Err(error) => return Err(Error::io(&path, error)),
        }
    }
    let folder = layout::pinned_agents_dir(issue);
    let read = match fs::read_dir(&folder) {
        Ok(read) => read,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(Error::io(&folder, error)),
    };
    let mut found: Vec<(PathBuf, String)> = Vec::new();
    for item in read {
        let item = item.map_err(|error| Error::io(&folder, error))?;
        let path = item.path();
        if path.is_dir()
            || path.extension().and_then(|extension| extension.to_str()) != Some("toml")
        {
            continue;
        }
        let policy = Policy::read(&path)?;
        found.push((path, policy.content_hash()));
    }
    match found.len() {
        0 => Ok(None),
        1 => Ok(found.pop()),
        _ => Err(Error::Run(format!(
            "more than one agent policy is pinned under `{}`; there is no single `policy_hash` \
             to verify",
            folder.display()
        ))),
    }
}

/// A workflow and where preparation read it from.
struct ResolvedSource {
    workflow: Workflow,
    flow_id: String,
    policy: Option<Policy>,
    flow_source: FlowSource,
    workflow_path: PathBuf,
}

/// Resolve the workflow an issue reads, without validation or skill checks.
///
/// The issue's pinned copy always wins. Only when it is absent does an explicit
/// selection or the repository's default rule resolve a flow through
/// [`FlowSet`]. A selection that differs from the pinned workflow's identity is
/// refused; the pin is never rewritten.
fn resolve_source(
    issue: &Path,
    repo_root: &Path,
    selection: Option<&str>,
) -> Result<ResolvedSource> {
    let pin = layout::pinned_workflow(issue);
    if pin.is_file() {
        let workflow = Workflow::read(&pin)?;
        if let Some(selected) = selection
            && selected != workflow.name.as_str()
        {
            return Err(Error::Flow(format!(
                "the issue is already pinned to flow `{}` at {}; the requested flow `{selected}` \
                 does not match it, and a pinned run cannot switch flows",
                workflow.name,
                pin.display()
            )));
        }
        return Ok(ResolvedSource {
            flow_id: workflow.name.clone(),
            policy: read_pinned_policy(issue, &workflow)?,
            workflow,
            flow_source: FlowSource::Pinned,
            workflow_path: pin,
        });
    }

    let set = FlowSet::discover(repo_root)?;
    let resolved = set.resolve(selection).map_err(|error| {
        if set.is_empty() {
            // Keep the issue's pin and the repository's default path in the
            // refusal: a run needs a flow, and this is where a person adds one.
            Error::Flow(format!(
                "{error}; the issue is not pinned at {} and the repository has no flow file at {}",
                pin.display(),
                layout::workflow_file(repo_root).display()
            ))
        } else {
            error
        }
    })?;
    Ok(ResolvedSource {
        flow_id: resolved.id,
        policy: resolved.policy,
        workflow: resolved.workflow,
        flow_source: FlowSource::Repository(resolved.source),
        workflow_path: resolved.path,
    })
}

/// Read the agent policy pinned into an issue folder, when one is there.
///
/// The pinned copy lives at `<issue>/agents/<agent-id>.toml` beside the pinned
/// workflow. A pinned policy that cannot be read, is not named after its
/// agent, or does not match the pinned flow's steps is an error, not a hidden
/// fallback: the issue folder is a record, and a broken record is refused
/// before any session starts.
fn read_pinned_policy(issue: &Path, workflow: &Workflow) -> Result<Option<Policy>> {
    let folder = layout::pinned_agents_dir(issue);
    let read = match fs::read_dir(&folder) {
        Ok(read) => read,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) if error.kind() == std::io::ErrorKind::NotADirectory => {
            return Err(Error::Flow(format!(
                "the pinned agent policy folder {} is not a directory",
                folder.display()
            )));
        }
        Err(error) => return Err(Error::io(&folder, error)),
    };
    let mut policies = Vec::new();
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
        let policy = Policy::read(&path)?;
        if path.file_stem().and_then(|stem| stem.to_str()) != Some(policy.agent.as_str()) {
            return Err(Error::Flow(format!(
                "the pinned agent policy at {} has the wrong file name; it must be \
                 `<agent-id>.toml` for agent `{}`",
                path.display(),
                policy.agent
            )));
        }
        policy
            .validate(workflow, &workflow.name)
            .map_err(|error| match error {
                Error::Flow(reason) => Error::Flow(format!("{}: {reason}", path.display())),
                other => other,
            })?;
        policies.push(policy);
    }
    match policies.len() {
        0 => Ok(None),
        1 => Ok(policies.pop()),
        _ => Err(Error::Flow(format!(
            "the issue pins more than one agent policy under {}; one flow has one agent",
            folder.display()
        ))),
    }
}

impl Prepared {
    /// Whether this run reads the issue's pinned copy rather than a repository
    /// flow. A pinned copy is already in place and [`Prepared::pin_workflow`]
    /// never rewrites it.
    pub fn is_pinned(&self) -> bool {
        self.flow_source.is_pinned()
    }

    /// Pin the graph this run starts on and its agent policy, when it has
    /// one, into the issue folder.
    ///
    /// A flow belongs to the repository and gathers revisions while runs drive;
    /// a run reads the copy it started on, so a save in the flow editor never
    /// changes the graph under a step that is already running. A folder that
    /// already carries a copy keeps it: that is the revision this run was
    /// started on. The policy copy (`<issue>/agents/<agent>.toml`) follows the
    /// same rule: an existing pin is kept, and the policy is written before
    /// the workflow so a failed policy write leaves the issue unpinned rather
    /// than half-pinned.
    ///
    /// # Errors
    ///
    /// The graph's validation error, or the filesystem's.
    pub fn pin_workflow(&self) -> Result<()> {
        // Write the policy first: a failure there leaves the workflow unpinned,
        // so the next attempt resolves the repository flow again and retries
        // the same pair; the reverse order would pin a flow with no policy.
        if let Some(policy) = &self.policy {
            let policy_copy = layout::pinned_policy(&self.issue, &policy.agent);
            if !policy_copy.is_file() {
                let text = policy.to_toml()?;
                crate::artifact::write_atomic(&policy_copy, &text)?;
            }
        }
        let copy = layout::pinned_workflow(&self.issue);
        if copy.is_file() {
            return Ok(());
        }
        self.workflow.write(copy)
    }

    /// Whether `run.md` already exists, so the next run continues its record.
    pub fn resume(&self) -> bool {
        self.issue.join("run.md").is_file()
    }

    /// Build the runner config for `harness`, with the run's log lines going to
    /// `log` and its control seam reading `control`.
    ///
    /// Every field the CLI used to assemble by hand is set here: the issue
    /// folder and the repository work directory. The gates and the merge policy
    /// are the graph's own now, so they travel with `self.workflow`.
    ///
    /// `resume` is what the driver knows and the record does not: whether this
    /// run is continued because a person retried a blocked one, or for any
    /// other reason. Only [`ResumeReason::Retry`] opens a new attempt window,
    /// when the runner loads the record.
    pub fn config<H>(
        &self,
        harness: H,
        log: Box<dyn LogSink>,
        control: Box<dyn Control>,
        resume: ResumeReason,
    ) -> RunnerConfig<H>
    where
        H: Harness + Clone + Send + Sync + 'static,
    {
        let mut config = RunnerConfig::new(self.issue.clone(), self.workflow.clone(), harness);
        config.workdir = self.repo.root.clone();
        config.repo = Some(self.repo.clone());
        config.control = control;
        config.log = log;
        config.resume = resume;
        config.policy = self.policy.clone();
        config
    }

    /// Build the runner config for a harness factory.
    ///
    /// A run may have several steps in flight at once, and one harness cannot
    /// serve two of them, so the app hands the engine a factory that opens a
    /// fresh door connection per step.
    pub fn config_with_factory<F>(
        &self,
        factory: F,
        log: Box<dyn LogSink>,
        control: Box<dyn Control>,
        resume: ResumeReason,
    ) -> RunnerConfig<F::Harness>
    where
        F: crate::harness::HarnessFactory + Send + Sync + 'static,
    {
        let mut config =
            RunnerConfig::with_factory(self.issue.clone(), self.workflow.clone(), factory);
        config.workdir = self.repo.root.clone();
        config.repo = Some(self.repo.clone());
        config.control = control;
        config.log = log;
        config.resume = resume;
        config.policy = self.policy.clone();
        config
    }

    /// Open the runner for `config`: a fresh run when the issue has no
    /// `run.md`, a resumed one when it does.
    pub fn runner<H: Harness + Clone + Send + Sync + 'static>(
        &self,
        config: RunnerConfig<H>,
    ) -> Result<Runner<H>> {
        if self.resume() {
            Runner::resume(config)
        } else {
            Runner::new(config)
        }
    }

    /// Open the runner for a config whose harnesses come from a factory.
    pub fn runner_with_factory<H: Harness + Send + 'static>(
        &self,
        config: RunnerConfig<H>,
    ) -> Result<Runner<H>> {
        if self.resume() {
            Runner::resume_with_factory(config)
        } else {
            Runner::with_factory(config)
        }
    }

    /// Refuse a working tree that is dirty outside the engine's issue folders.
    ///
    /// The protocol puts every issue folder directly under `.scratch/`, and the
    /// engine writes only there (and commits it before the merge queue insists
    /// on a clean `main`). That area may be dirty: one run's `run.md` must not
    /// refuse starting another run. Anything else uncommitted is someone else's
    /// work, so starting a run over it is a refusal and not a warning.
    ///
    /// # Errors
    ///
    /// Returns [`Error::Run`] naming the first dirty path outside the issue
    /// folders, or a git failure when the status cannot be read.
    pub fn require_clean(&self) -> Result<()> {
        require_clean_tree(&self.repo.root)
    }

    /// Early warnings about the repository setup, before any session starts.
    ///
    /// The run's record lives under `.scratch/`; the engine commits that
    /// folder to `main`, so a repository that does not ignore `.scratch/`
    /// publishes its run records. This is a warning, not a refusal: the engine
    /// needs the folder committable to keep its two commit points.
    pub fn warnings(&self) -> Vec<String> {
        preflight_warnings(&self.repo.root)
    }
}

/// Refuse a working tree that is dirty outside the engine's issue folders.
///
/// This is the one implementation of the rule: [`Prepared::require_clean`] is
/// the driver's early reading of it, and [`crate::run::Runner::build`] runs it
/// again so the engine itself owns the invariant (AGENTS.md, decision 13).
///
/// # Errors
///
/// Returns [`Error::Run`] naming the first dirty path outside `.scratch/`, or a
/// git failure when the status cannot be read.
pub(crate) fn require_clean_tree(repo_root: &Path) -> Result<()> {
    require_main_checkout(repo_root)?;
    let root = canonical_or_self(repo_root);
    let status = git(&root, &["status", "--porcelain", "-z"])?;
    if let Some(path) = dirty_entries(&status)
        .into_iter()
        .find(|path| !is_engine_path(path))
    {
        return Err(Error::Run(format!(
            "the working tree has uncommitted changes outside the issue folders under \
             `.scratch/`: {}; commit or stash them before a run starts",
            path.display()
        )));
    }
    Ok(())
}

/// Refuse a checkout that is not on `main`, naming the branch or detached HEAD
/// and how to fix it.
///
/// Warp-flow commits its issue folders and merges task branches only on
/// `main`; starting on another branch or a detached HEAD would spend sessions
/// and then skip both commit points. Only `main` is supported (no alternative
/// main-branch configuration).
///
/// # Errors
///
/// Returns [`Error::Run`] naming the checked-out branch (or detached HEAD), or
/// a git failure when the branch cannot be read.
pub(crate) fn require_main_checkout(repo_root: &Path) -> Result<()> {
    let root = canonical_or_self(repo_root);
    let branch = checked_out_branch(&root)?;
    match branch.as_deref() {
        Some("main") => Ok(()),
        Some(branch) => Err(Error::Run(format!(
            "the repository checkout {} is on branch `{branch}`, not `main`; warp-flow starts \
             only on `main` — check out `main` and start again",
            root.display()
        ))),
        None => Err(Error::Run(format!(
            "the repository checkout {} is on a detached HEAD, not `main`; warp-flow starts \
             only on `main` — check out `main` and start again",
            root.display()
        ))),
    }
}

/// The branch checked out in `dir`, or `None` for a detached HEAD.
fn checked_out_branch(dir: &Path) -> Result<Option<String>> {
    let run = git_output(dir, &["symbolic-ref", "--short", "-q", "HEAD"])?;
    if !run.status.success() {
        return Ok(None);
    }
    let branch = String::from_utf8_lossy(&run.stdout).trim().to_owned();
    Ok((!branch.is_empty()).then_some(branch))
}

/// Whether `.scratch/` is ignored by the repository's ignore rules.
fn scratch_ignored(repo_root: &Path) -> bool {
    git_output(repo_root, &["check-ignore", "-q", "--", ".scratch"])
        .map(|run| run.status.success())
        .unwrap_or(false)
}

/// Early non-fatal setup warnings for a repository, before any session starts.
///
/// The engine commits the issue folder to `main`, so a repository that does
/// not ignore `.scratch/` will publish run records; the warning names that
/// once instead of refusing a valid (and, in this suite, standard) setup.
pub(crate) fn preflight_warnings(repo_root: &Path) -> Vec<String> {
    let root = canonical_or_self(repo_root);
    if scratch_ignored(&root) {
        Vec::new()
    } else {
        vec![format!(
            "`.scratch/` is not ignored in {}; run records under `.scratch/` will be committed \
             to `main`",
            root.display()
        )]
    }
}

/// `(step_id, skill_name)` pairs for enabled steps whose declared `skill` this build does not ship.
///
/// This is the one canonical skill rule shared by [`prepare_with_flow`] and
/// `doctor`: an enabled step's declared `skill` must resolve in
/// `skill::document`. A disabled step is skipped: it will not run, so a skill
/// this build does not ship is not a reason to refuse the run.
pub fn missing_skills(workflow: &Workflow) -> Vec<(String, String)> {
    workflow
        .enabled_steps()
        .filter_map(|step| {
            let name = step.skill.as_deref()?;
            skill::document(name)
                .is_none()
                .then(|| (step.id.clone(), name.to_owned()))
        })
        .collect()
}

/// Reject a step whose declared skill this build does not ship, before any run.
///
/// The prompt carries the skill document itself (ADR-0008), so a name without
/// one is a misconfigured workflow, not a session's problem: catching it here
/// names the step a person can fix instead of spending three attempts on a
/// session that goes looking for the document and runs out of time.
fn check_skills(workflow: &Workflow) -> Result<()> {
    let missing = missing_skills(workflow);
    if missing.is_empty() {
        return Ok(());
    }
    let named = missing
        .iter()
        .map(|(step_id, name)| format!("step `{step_id}` names the skill `{name}`"))
        .collect::<Vec<_>>()
        .join(", ");
    Err(Error::Run(format!(
        "{named}, which this build does not ship; it ships: {}",
        skill::shipped()
    )))
}

/// The run-readiness rules that are deliberately stricter than
/// [`Workflow::validate`]: no unfilled `REPLACE:` placeholder on an enabled
/// gate, no `timeout_secs = 0` on an enabled gate, and no colliding `produces`
/// paths among enabled steps (`produces-reserved` is already in `validate` and
/// checked here too for defense in depth).
///
/// Kept apart from `Workflow::validate` so the shipped authoring skeleton in
/// `docs/flow-example/workflow.toml` still passes `validate()`. Both
/// [`prepare_with_flow`] and `flows::import_flow` call this so `run` and
/// `import` refuse the same runtime-breaking graphs.
pub(crate) fn validate_runtime_readiness(workflow: &Workflow, existing_pin: bool) -> Result<()> {
    workflow.validate_no_placeholders()?;
    let blocking: Vec<String> = workflow
        .diagnostics()
        .into_iter()
        .filter(|finding| {
            if !finding.severity.is_blocking() {
                return false;
            }
            // `disable-mcp-unsupported-harness` refuses a fresh pin and import,
            // never an already pinned run's build/resume: an existing pinned run
            // must always stay abandonable through the engine.
            if existing_pin && finding.code == "disable-mcp-unsupported-harness" {
                return false;
            }
            matches!(
                finding.code,
                "produces-collision"
                    | "gate-timeout-zero"
                    | "produces-reserved"
                    | "replace-placeholder"
                    | "disable-mcp-unsupported-harness"
            )
        })
        .map(|finding| finding.message)
        .collect();
    if !blocking.is_empty() {
        return Err(Error::Workflow(blocking.join("; ")));
    }
    Ok(())
}

/// The issue's title: `spec.md`'s front-matter `title:`, else its first
/// `# ` heading, else the folder name.
///
/// One resolver for the run screen (`prepare`) and the closing report
/// (`summary`): [`crate::summary::spec_title`] owns the rule, so the two cannot
/// disagree about what the issue is called (EN-06).
fn title_of(issue: &Path) -> String {
    crate::summary::spec_title(issue)
}

/// A path with its symlinks resolved when possible, so a prefix means what it
/// says; the path itself when it cannot be resolved.
fn canonical_or_self(path: &Path) -> PathBuf {
    path.canonicalize().unwrap_or_else(|_| path.to_path_buf())
}

/// Whether a dirty entry lives in the engine's own issue area: everything under
/// `.scratch/`, which the protocol reserves for issue folders and the engine
/// writes. An untracked `.scratch/` itself (which git collapses into one
/// `?? .scratch/` entry) is that area too.
pub(crate) fn is_engine_path(path: &Path) -> bool {
    matches!(
        path.components().next(),
        Some(std::path::Component::Normal(name)) if name == ".scratch"
    )
}

/// The paths `git status --porcelain -z` reports, in its own order.
///
/// A rename or copy entry carries the destination path first and its source as
/// a second NUL-separated field. Both fields belong to the one change and the
/// source is consumed so it is not mistaken for another entry's path, but a
/// rename's source is itself a dirty path: moving a tracked file from outside
/// `.scratch/` into the issue area deletes a path outside the engine's own
/// area, and must still refuse the clean-tree rule. A copy leaves its source
/// untouched, so only the destination counts for it.
pub(crate) fn dirty_entries(status: &str) -> Vec<PathBuf> {
    let mut paths = Vec::new();
    let mut fields = status.split('\0').filter(|field| !field.is_empty());
    while let Some(field) = fields.next() {
        if field.len() < 4 {
            continue;
        }
        let (code, path) = field.split_at(3);
        paths.push(PathBuf::from(path));
        let code = code.chars().take(2);
        let renamed = code.clone().any(|character| character == 'R');
        if (renamed || code.into_iter().any(|character| character == 'C'))
            && let Some(source) = fields.next()
            && renamed
        {
            paths.push(PathBuf::from(source));
        }
    }
    paths
}

/// Run one git command in `dir`, returning its output whatever the exit code.
fn git_output(dir: &Path, args: &[&str]) -> Result<std::process::Output> {
    let mut command = Command::new("git");
    command
        .arg("-C")
        .arg(dir)
        .args(args)
        .env("GIT_TERMINAL_PROMPT", "0")
        .stdin(std::process::Stdio::null());
    crate::process::hide_console(&mut command);
    command
        .output()
        .map_err(|error| Error::Run(format!("could not run git in {}: {error}", dir.display())))
}

/// Run one git command in `dir` and return its standard output.
fn git(dir: &Path, args: &[&str]) -> Result<String> {
    let output = git_output(dir, args)?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        let reason = stderr
            .lines()
            .map(str::trim)
            .rfind(|line| !line.is_empty())
            .unwrap_or("git failed");
        return Err(Error::Run(format!(
            "git could not read the working tree in {}: {reason}",
            dir.display()
        )));
    }
    Ok(String::from_utf8_lossy(&output.stdout).into_owned())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::flows::flow_path;
    use crate::test_support::TempDir;

    const WORKFLOW: &str = r#"
schema = 3
name = "implement"
revision = 1

[[step]]
id = "check"
kind = "gate"
command = "true"

[[step]]
id = "code"
kind = "harness"
skill = "code"
        depends_on = ["check"]
"#;

    /// The two-step test workflow under another name, at `revision`.
    fn flow_toml(name: &str, revision: u32) -> String {
        WORKFLOW
            .replacen("implement", name, 1)
            .replace("revision = 1", &format!("revision = {revision}"))
    }

    /// The test workflow with a dependency on a step that does not exist.
    fn broken_toml(name: &str, revision: u32) -> String {
        flow_toml(name, revision)
            .replace(r#"depends_on = ["check"]"#, r#"depends_on = ["missing"]"#)
    }

    /// Write a valid repository flow into `source` under `root`.
    fn seed_flow(root: &Path, source: FlowRef, name: &str, revision: u32) {
        let path = flow_path(root, &source);
        fs::create_dir_all(path.parent().expect("the flow folder")).expect("create .flow");
        fs::write(path, flow_toml(name, revision)).expect("write the flow");
    }

    const AGENT: &str = "warp-flow-demo-flow-7f3a01";

    /// A one-harness flow whose step names the agent.
    fn agent_flow_toml(name: &str, revision: u32, agent: &str) -> String {
        format!(
            r#"schema = 3
name = "{name}"
revision = {revision}

[[step]]
id = "code"
kind = "harness"
skill = "code"
agent = "{agent}"
"#
        )
    }

    /// The flow's agent policy, at the flow's revision.
    fn agent_policy(flow: &str, agent: &str) -> crate::isolation::Policy {
        let mut policy = crate::isolation::Policy::base(flow, agent, vec!["code".to_owned()]);
        policy.revision = 3;
        policy
    }

    /// Write a policy into the repository's `.flow/agents/`.
    fn seed_agent_policy(root: &Path, policy: &crate::isolation::Policy) {
        let path = crate::isolation::policy_path(root, &policy.agent);
        fs::create_dir_all(path.parent().expect("the agents folder")).expect("agents folder");
        fs::write(&path, policy.to_toml().expect("policy toml")).expect("write the policy");
    }

    /// Run one git command and fail the test when it does.
    fn run_git(dir: &Path, args: &[&str]) {
        let output = Command::new("git")
            .args(args)
            .current_dir(dir)
            .env("GIT_TERMINAL_PROMPT", "0")
            .output()
            .expect("git runs");
        assert!(
            output.status.success(),
            "git {args:?} in {} failed: {}",
            dir.display(),
            String::from_utf8_lossy(&output.stderr)
        );
    }

    /// A committed throwaway repository with one issue folder.
    fn fixture(dir: &TempDir) -> (PathBuf, PathBuf) {
        fixture_with_pin(dir, Some(WORKFLOW))
    }

    /// A committed throwaway repository with one unpinned issue folder, so
    /// preparation must resolve the repository's flows.
    fn unpinned_fixture(dir: &TempDir) -> (PathBuf, PathBuf) {
        fixture_with_pin(dir, None)
    }

    fn fixture_with_pin(dir: &TempDir, pin: Option<&str>) -> (PathBuf, PathBuf) {
        let root = dir.path().join("repo");
        fs::create_dir(&root).expect("repository directory");
        run_git(&root, &["init", "--initial-branch=main", "--quiet"]);
        run_git(&root, &["config", "user.email", "engine@example.com"]);
        run_git(&root, &["config", "user.name", "Engine Probe"]);
        run_git(&root, &["config", "commit.gpgsign", "false"]);
        fs::create_dir_all(layout::dir(&root)).expect("the .flow folder");

        let issue = root.join(".scratch/demo");
        fs::create_dir_all(issue.join("issues")).expect("issue folder");
        if let Some(pin) = pin {
            fs::write(layout::pinned_workflow(&issue), pin).expect("workflow.toml");
        }
        fs::write(
            issue.join("spec.md"),
            "---\nstatus: ready-for-agent\n---\n\n# Tidy the rail\n\nBody.\n",
        )
        .expect("spec.md");
        fs::write(
            issue.join("issues/01-first.md"),
            "# 01: First task\n\n**What to build:** a thing.\n**Blocked by:** None\n\
             **Status:** ready-for-agent\n**Category:** feature\n\n- [ ] done\n",
        )
        .expect("task file");

        run_git(&root, &["add", "-A"]);
        run_git(&root, &["commit", "--quiet", "-m", "issue"]);
        (root, issue)
    }

    #[test]
    fn preparation_reads_the_repository_flow_workflow_and_tasks() {
        let dir = TempDir::new();
        let (root, issue) = fixture(&dir);

        let prepared = prepare(&issue).expect("prepares");
        assert_eq!(prepared.repo.root, root);
        assert_eq!(prepared.issue, issue);
        assert_eq!(prepared.title, "Tidy the rail");
        assert_eq!(prepared.workflow.name, "implement");
        assert_eq!(prepared.workflow.steps.len(), 2);
        assert_eq!(prepared.state.tasks().len(), 1);
        assert!(!prepared.resume(), "a fresh issue has no run.md");

        let config = prepared.config(
            crate::harness::FakeHarness::new(),
            Box::new(crate::run::NullLog),
            Box::new(crate::control::KeepGoing),
            ResumeReason::Continue,
        );
        assert_eq!(config.workdir, root);
        assert_eq!(config.repo.map(|repo| repo.root), Some(root));
        assert_eq!(config.issue, issue);
        assert_eq!(config.max_attempts, crate::run::DEFAULT_MAX_ATTEMPTS);
    }

    /// The run's title is data with a schema: `spec.md`'s front-matter
    /// `title:` names it, else the first `# ` heading, else the folder id. A
    /// section heading in the body never renames the run.
    #[test]
    fn a_specs_title_comes_from_its_front_matter_before_any_heading() {
        let dir = TempDir::new();
        let (_root, issue) = fixture(&dir);
        fs::write(
            issue.join("spec.md"),
            "---\ntitle: Real title\nstatus: ready-for-agent\n---\n\n\
             # Implementation plan\n\nBody.\n",
        )
        .expect("spec.md");

        let prepared = prepare(&issue).expect("prepares");
        assert_eq!(prepared.title, "Real title");
    }

    #[test]
    fn a_spec_without_a_title_key_keeps_its_first_heading() {
        let dir = TempDir::new();
        let (_root, issue) = fixture(&dir);

        let prepared = prepare(&issue).expect("prepares");
        assert_eq!(prepared.title, "Tidy the rail");
    }

    #[test]
    fn a_spec_with_no_title_and_no_heading_keeps_the_folder_name() {
        let dir = TempDir::new();
        let (_root, issue) = fixture(&dir);
        fs::write(issue.join("spec.md"), "Just prose, no heading.\n").expect("spec.md");

        let prepared = prepare(&issue).expect("prepares");
        assert_eq!(prepared.title, "demo");
    }

    #[test]
    fn a_malformed_front_matter_degrades_to_the_body_heading() {
        let dir = TempDir::new();
        let (_root, issue) = fixture(&dir);
        // No closing fence: the document is malformed, so there is no front
        // matter to read and the heading is all preparation has.
        fs::write(
            issue.join("spec.md"),
            "---\ntitle: Real title\n\n# Tidy the rail\n",
        )
        .expect("spec.md");

        let prepared = prepare(&issue).expect("prepares");
        assert_eq!(prepared.title, "Tidy the rail");
    }

    #[test]
    fn a_workflow_naming_an_unshipped_skill_is_refused_before_a_harness() {
        let dir = TempDir::new();
        let (_root, issue) = fixture(&dir);
        // The suite's own template names `analyze`; `repair` is a document the
        // plan lists but this build does not ship yet.
        fs::write(
            layout::pinned_workflow(&issue),
            WORKFLOW.replace(r#"skill = "code""#, r#"skill = "repair""#),
        )
        .expect("workflow.toml");

        let error = prepare(&issue).expect_err("an unshipped skill is refused");
        let text = error.to_string();
        assert!(text.contains("`repair`"), "the name is quoted: {text}");
        assert!(
            text.contains("does not ship"),
            "the refusal says what is wrong: {text}"
        );
        assert!(
            text.contains("analyze, code, review, summary, merge-conflict"),
            "the refusal names what is available: {text}"
        );
    }

    #[test]
    fn a_run_record_makes_the_preparation_resumable() {
        let dir = TempDir::new();
        let (_root, issue) = fixture(&dir);
        fs::write(issue.join("run.md"), "---\nstatus: paused\n---\n# Run\n").expect("run.md");
        let prepared = prepare(&issue).expect("prepares");
        assert!(prepared.resume());
    }

    #[test]
    fn a_dirty_tree_outside_the_issue_folder_is_refused() {
        let dir = TempDir::new();
        let (root, issue) = fixture(&dir);
        let prepared = prepare(&issue).expect("prepares");
        prepared.require_clean().expect("a clean tree starts");

        fs::write(root.join("scratch.txt"), "someone else's work\n").expect("dirty file");
        let error = prepared
            .require_clean()
            .expect_err("a dirty tree is refused");
        assert!(
            error.to_string().contains("outside the issue folders"),
            "{error}"
        );
        assert!(error.to_string().contains("scratch.txt"), "{error}");
    }

    #[test]
    fn a_rename_into_the_issue_area_still_dirties_its_source() {
        let dir = TempDir::new();
        let (root, issue) = fixture(&dir);
        fs::write(root.join("outside.txt"), "someone else's work\n").expect("tracked file");
        run_git(&root, &["add", "outside.txt"]);
        run_git(&root, &["commit", "--quiet", "-m", "add outside"]);
        // `git status --porcelain -z` reports the destination first and the
        // source second. The destination is under `.scratch/`, but the rename
        // deleted a path outside it, which is still dirty work.
        run_git(&root, &["mv", "outside.txt", ".scratch/demo/outside.txt"]);

        let prepared = prepare(&issue).expect("prepares");
        let error = prepared
            .require_clean()
            .expect_err("a rename out of the tree is refused");
        assert!(
            error.to_string().contains("outside the issue folders"),
            "{error}"
        );
        assert!(
            error.to_string().contains("outside.txt"),
            "the refusal names the source path: {error}"
        );
    }

    #[test]
    fn a_dirty_issue_folder_is_the_engines_own_to_commit() {
        let dir = TempDir::new();
        let (_root, issue) = fixture(&dir);
        let prepared = prepare(&issue).expect("prepares");
        fs::write(issue.join("run.md"), "---\nstatus: running\n---\n# Run\n").expect("run.md");
        fs::create_dir_all(issue.join("questions")).expect("questions folder");
        fs::write(
            issue.join("questions/01.md"),
            "---\nstate: open\n---\n# Question\n",
        )
        .expect("question file");
        prepared
            .require_clean()
            .expect("the issue folder is the engine's to write");
    }

    #[test]
    fn a_folder_without_a_copy_reads_the_repository_template() {
        let dir = TempDir::new();
        let (root, issue) = fixture(&dir);
        // the template belongs to the repository; the issue folder carries none
        fs::rename(
            layout::pinned_workflow(&issue),
            layout::workflow_file(&root),
        )
        .expect("the template moved to the repository");
        let prepared = prepare(&issue).expect("prepares");
        assert_eq!(prepared.workflow_path, layout::workflow_file(&root));
        assert_eq!(prepared.workflow.name, "implement");
        assert_eq!(prepared.flow_id, "implement");
        assert_eq!(
            prepared.flow_source,
            FlowSource::Repository(FlowRef::Legacy),
            "the repository's legacy flow is the default"
        );
        assert!(!prepared.is_pinned());

        // the run pins the revision it starts on: the copy lands in its folder
        prepared.pin_workflow().expect("pins");
        assert!(layout::pinned_workflow(&issue).is_file());
        let pinned = Workflow::read(layout::pinned_workflow(&issue)).expect("the copy reads");
        assert_eq!(pinned.revision, prepared.workflow.revision);

        // and a folder that already carries one keeps it
        fs::write(
            layout::pinned_workflow(&issue),
            WORKFLOW.replace("revision = 1", "revision = 7"),
        )
        .expect("a newer copy");
        let prepared = prepare(&issue).expect("prepares");
        assert_eq!(prepared.workflow_path, layout::pinned_workflow(&issue));
        assert_eq!(prepared.flow_source, FlowSource::Pinned);
        assert!(prepared.is_pinned());
        prepared.pin_workflow().expect("pins nothing");
        let kept = Workflow::read(layout::pinned_workflow(&issue)).expect("the copy reads");
        assert_eq!(kept.revision, 7, "the pinned copy is the run's own");
    }

    #[test]
    fn an_unpinned_flow_with_a_policy_pins_both_beside_the_issue() {
        let dir = TempDir::new();
        let (root, issue) = unpinned_fixture(&dir);
        fs::write(
            layout::workflow_file(&root),
            agent_flow_toml("implement", 3, AGENT),
        )
        .expect("write the flow");
        seed_agent_policy(&root, &agent_policy("implement", AGENT));

        let prepared = prepare(&issue).expect("prepares");
        assert_eq!(
            prepared.flow_source,
            FlowSource::Repository(FlowRef::Legacy)
        );
        assert_eq!(
            prepared.policy.as_ref().map(|policy| policy.agent.as_str()),
            Some(AGENT)
        );
        let config = prepared.config(
            crate::harness::FakeHarness::new(),
            Box::new(crate::run::NullLog),
            Box::new(crate::control::KeepGoing),
            ResumeReason::Continue,
        );
        assert_eq!(
            config.policy.as_ref().map(|policy| policy.agent.as_str()),
            Some(AGENT),
            "the runner config carries the run's policy"
        );

        prepared.pin_workflow().expect("pins both files");
        let pin = layout::pinned_workflow(&issue);
        let policy_pin = layout::pinned_policy(&issue, AGENT);
        assert!(pin.is_file());
        assert!(policy_pin.is_file());
        assert_eq!(
            crate::isolation::Policy::read(&policy_pin).expect("the pinned policy"),
            agent_policy("implement", AGENT)
        );

        // The issue now reads its own pinned pair; the repository moving on
        // does not change what the run starts on.
        let mut newer = agent_policy("implement", AGENT);
        newer.revision = 4;
        newer.capabilities.web = true;
        seed_agent_policy(&root, &newer);
        fs::write(
            layout::workflow_file(&root),
            agent_flow_toml("implement", 4, AGENT),
        )
        .expect("write the newer flow");
        let resumed = prepare(&issue).expect("prepares the pin");
        assert_eq!(resumed.flow_source, FlowSource::Pinned);
        assert_eq!(resumed.workflow.revision, 3);
        assert_eq!(resumed.policy, Some(agent_policy("implement", AGENT)));
        assert_eq!(
            fs::read_to_string(&policy_pin).expect("the policy pin"),
            agent_policy("implement", AGENT)
                .to_toml()
                .expect("policy toml")
        );

        // Pinning again never rewrites either file.
        let before_flow = fs::read(&pin).expect("the flow pin");
        resumed.pin_workflow().expect("pins nothing");
        assert_eq!(fs::read(&pin).expect("the flow pin"), before_flow);
        assert_eq!(
            crate::isolation::Policy::read(&policy_pin).expect("the policy pin"),
            agent_policy("implement", AGENT)
        );
    }

    #[test]
    fn a_pinned_policy_that_does_not_match_its_pinned_flow_refuses_the_run() {
        let dir = TempDir::new();
        let (root, issue) = unpinned_fixture(&dir);
        fs::write(
            layout::workflow_file(&root),
            agent_flow_toml("implement", 3, AGENT),
        )
        .expect("write the flow");
        seed_agent_policy(&root, &agent_policy("implement", AGENT));
        let prepared = prepare(&issue).expect("prepares");
        prepared.pin_workflow().expect("pins");

        let policy_pin = layout::pinned_policy(&issue, AGENT);
        let mut drifted = agent_policy("implement", AGENT);
        drifted.steps = vec!["other".to_owned()];
        fs::write(&policy_pin, drifted.to_toml().expect("policy toml"))
            .expect("corrupt the policy pin");

        let error = prepare(&issue).expect_err("a broken pinned policy stops the run");
        assert!(matches!(error, Error::Flow(_)), "{error}");
        let text = error.to_string();
        assert!(
            text.contains("agent policy") && text.contains("`other`"),
            "{text}"
        );
    }

    #[test]
    fn a_missing_workflow_is_a_preparation_error() {
        let dir = TempDir::new();
        let (_root, issue) = fixture(&dir);
        fs::remove_file(layout::pinned_workflow(&issue)).expect("remove workflow");
        let error = prepare(&issue).expect_err("no workflow");
        assert!(matches!(error, Error::Flow(_)), "{error}");
        let message = error.to_string();
        assert!(message.contains("workflow.toml"), "{message}");
        assert!(
            message.contains("no flow files"),
            "the refusal names the repository flow set: {message}"
        );

        let error = prepare_with_flow(&issue, Some("review")).expect_err("no flow to select");
        let message = error.to_string();
        assert!(message.contains("`review`"), "{message}");
        assert!(message.contains("workflow.toml"), "{message}");
    }

    #[test]
    fn a_gate_step_without_a_command_is_refused() {
        let dir = TempDir::new();
        let (_root, issue) = fixture(&dir);
        fs::write(
            layout::pinned_workflow(&issue),
            "schema = 3\nname = \"implement\"\nrevision = 1\n\n[[step]]\n\
             id = \"check\"\nkind = \"gate\"\n",
        )
        .expect("workflow.toml");
        let error = prepare(&issue).expect_err("no command");
        assert!(error.to_string().contains("has no command"), "{error}");
    }

    #[test]
    fn a_workflow_with_no_enabled_step_is_refused() {
        let dir = TempDir::new();
        let (_root, issue) = fixture(&dir);
        fs::write(
            layout::pinned_workflow(&issue),
            "schema = 3\nname = \"implement\"\nrevision = 1\n\n[[step]]\n\
             id = \"code\"\nkind = \"harness\"\nskill = \"code\"\nenabled = false\n",
        )
        .expect("workflow.toml");
        let error = prepare(&issue).expect_err("nothing enabled");
        assert!(error.to_string().contains("no enabled step"), "{error}");
    }

    #[test]
    fn a_disabled_step_naming_an_unshipped_skill_does_not_refuse_the_run() {
        // A step that will not run is not a reason to refuse the run: the
        // skill check follows the enabled steps.
        let dir = TempDir::new();
        let (_root, issue) = fixture(&dir);
        fs::write(
            layout::pinned_workflow(&issue),
            "schema = 3\nname = \"implement\"\nrevision = 1\n\n[[step]]\n\
             id = \"ghost\"\nkind = \"harness\"\nskill = \"not-shipped\"\nenabled = false\n\n\
             [[step]]\nid = \"code\"\nkind = \"harness\"\nskill = \"code\"\n",
        )
        .expect("workflow.toml");
        prepare(&issue).expect("a disabled step is not checked");
    }

    #[test]
    fn a_cyclic_workflow_is_refused_before_a_run() {
        // Preparation validates the graph, so Runner::new is not the first
        // thing to discover a broken one.
        let dir = TempDir::new();
        let (_root, issue) = fixture(&dir);
        fs::write(
            layout::pinned_workflow(&issue),
            "schema = 3\nname = \"implement\"\nrevision = 1\n\n[[step]]\n\
             id = \"one\"\nkind = \"harness\"\nskill = \"code\"\ndepends_on = [\"two\"]\n\n\
             [[step]]\nid = \"two\"\nkind = \"harness\"\nskill = \"code\"\n\
             depends_on = [\"one\"]\n",
        )
        .expect("workflow.toml");
        let error = prepare(&issue).expect_err("cycle");
        assert!(error.to_string().contains("cycle"), "{error}");
    }

    #[test]
    fn a_gate_step_carries_its_own_command_and_defaults() {
        let dir = TempDir::new();
        let (_root, issue) = fixture(&dir);
        let prepared = prepare(&issue).expect("prepares");
        let gate = prepared
            .workflow
            .step("check")
            .expect("check")
            .gate()
            .expect("a gate step becomes a gate");
        assert_eq!(gate.name, "check");
        assert_eq!(gate.command, "true");
        assert_eq!(gate.cwd, std::path::PathBuf::from("."));
        assert!(gate.timeout > std::time::Duration::ZERO);
    }

    #[test]
    fn an_unpinned_issue_resolves_the_selected_flow() {
        let dir = TempDir::new();
        let (root, issue) = unpinned_fixture(&dir);
        seed_flow(&root, FlowRef::Legacy, "implement", 2);
        seed_flow(&root, FlowRef::Named("review".to_owned()), "review", 3);
        assert!(!layout::pinned_workflow(&issue).exists());

        let prepared = prepare_with_flow(&issue, Some("review")).expect("the named selection");
        assert_eq!(prepared.flow_id, "review");
        assert_eq!(
            prepared.flow_source,
            FlowSource::Repository(FlowRef::Named("review".to_owned()))
        );
        assert_eq!(
            prepared.flow_source.flow_ref(),
            Some(&FlowRef::Named("review".to_owned()))
        );
        assert_eq!(
            prepared.workflow_path,
            layout::named_flow_file(&root, "review")
        );
        assert_eq!(prepared.workflow.name, "review");
        assert_eq!(prepared.workflow.revision, 3);
        assert!(!prepared.is_pinned());
        assert!(
            !layout::pinned_workflow(&issue).exists(),
            "preparation alone never pins"
        );

        // The legacy flow is selected by its embedded name.
        let legacy = prepare_with_flow(&issue, Some("implement")).expect("the legacy selection");
        assert_eq!(legacy.flow_id, "implement");
        assert_eq!(legacy.flow_source, FlowSource::Repository(FlowRef::Legacy));
        assert_eq!(legacy.workflow_path, layout::workflow_file(&root));
        assert_eq!(legacy.workflow.revision, 2);

        // The selected flow still pins at the issue's own copy.
        prepared.pin_workflow().expect("pin the selected flow");
        assert_eq!(
            layout::pinned_workflow(&issue),
            issue.join("workflow.toml"),
            "the pin stays at <issue>/workflow.toml for a named flow"
        );
        let pinned = Workflow::read(layout::pinned_workflow(&issue)).expect("the pin reads");
        assert_eq!(pinned.name, "review");
        assert_eq!(pinned.revision, 3);
    }

    #[test]
    fn preparation_without_a_selection_uses_the_default_flow() {
        let dir = TempDir::new();
        let (root, issue) = unpinned_fixture(&dir);
        seed_flow(&root, FlowRef::Legacy, "implement", 2);
        seed_flow(&root, FlowRef::Named("review".to_owned()), "review", 3);

        for prepared in [
            prepare(&issue).expect("the implicit default"),
            prepare_with_flow(&issue, None).expect("the explicit default"),
        ] {
            assert_eq!(prepared.flow_id, "implement");
            assert_eq!(
                prepared.flow_source,
                FlowSource::Repository(FlowRef::Legacy)
            );
            assert_eq!(prepared.workflow_path, layout::workflow_file(&root));
            assert_eq!(prepared.workflow.name, "implement");
            assert_eq!(prepared.workflow.revision, 2);
            assert!(!prepared.is_pinned());
        }

        // A sole named flow is the default when the repository has no legacy
        // flow; there is nothing to choose between.
        let sole = TempDir::new();
        let (root, issue) = unpinned_fixture(&sole);
        seed_flow(&root, FlowRef::Named("review".to_owned()), "review", 7);
        let prepared = prepare(&issue).expect("the sole flow");
        assert_eq!(prepared.flow_id, "review");
        assert_eq!(
            prepared.flow_source,
            FlowSource::Repository(FlowRef::Named("review".to_owned()))
        );
        assert_eq!(
            prepared.workflow_path,
            layout::named_flow_file(&root, "review")
        );
        assert_eq!(prepared.workflow.revision, 7);
    }

    #[test]
    fn multiple_named_flows_without_a_default_are_refused_until_selected() {
        let dir = TempDir::new();
        let (root, issue) = unpinned_fixture(&dir);
        seed_flow(&root, FlowRef::Named("review".to_owned()), "review", 1);
        seed_flow(&root, FlowRef::Named("run".to_owned()), "run", 1);

        let error = prepare(&issue).expect_err("no default to pick");
        assert!(matches!(error, Error::Flow(_)), "{error}");
        let message = error.to_string();
        assert!(message.contains("review"), "{message}");
        assert!(message.contains("run"), "{message}");
        assert!(message.contains("explicitly"), "{message}");
        let also = prepare_with_flow(&issue, None).expect_err("no default to pick");
        assert!(also.to_string().contains("explicitly"), "{also}");
        assert!(
            !layout::pinned_workflow(&issue).exists(),
            "a refused preparation pins nothing"
        );

        let selected = prepare_with_flow(&issue, Some("run")).expect("the explicit selection");
        assert_eq!(selected.flow_id, "run");
        assert_eq!(
            selected.flow_source,
            FlowSource::Repository(FlowRef::Named("run".to_owned()))
        );
        assert_eq!(selected.workflow.name, "run");
    }

    #[test]
    fn a_broken_default_is_an_error_not_a_fallback() {
        let dir = TempDir::new();
        let (root, issue) = unpinned_fixture(&dir);
        fs::write(layout::workflow_file(&root), broken_toml("implement", 1))
            .expect("broken legacy flow");
        seed_flow(&root, FlowRef::Named("review".to_owned()), "review", 1);

        let error = prepare(&issue).expect_err("the default is broken");
        assert!(matches!(error, Error::Flow(_)), "{error}");
        let message = error.to_string();
        assert!(message.contains("implement"), "{message}");
        assert!(message.contains("broken"), "{message}");
        assert!(message.contains("missing"), "{message}");
        assert!(
            !message.contains("review"),
            "the valid named flow is not a fallback: {message}"
        );
    }

    #[test]
    fn a_broken_selected_flow_is_an_error_not_a_fallback() {
        let dir = TempDir::new();
        let (root, issue) = unpinned_fixture(&dir);
        seed_flow(&root, FlowRef::Legacy, "implement", 2);
        fs::write(
            layout::named_flow_file(&root, "review"),
            broken_toml("review", 3),
        )
        .expect("broken named flow");

        let error =
            prepare_with_flow(&issue, Some("review")).expect_err("the selected flow is broken");
        assert!(matches!(error, Error::Flow(_)), "{error}");
        let message = error.to_string();
        assert!(message.contains("review"), "{message}");
        assert!(message.contains("broken"), "{message}");
        assert!(message.contains("missing"), "{message}");
        assert!(
            !message.contains("implement"),
            "the valid legacy default is not a fallback: {message}"
        );

        // A broken extra flow does not break the valid legacy default when it
        // is not chosen.
        let prepared = prepare(&issue).expect("the legacy default");
        assert_eq!(prepared.flow_id, "implement");
        assert_eq!(
            prepared.flow_source,
            FlowSource::Repository(FlowRef::Legacy)
        );
    }

    #[test]
    fn a_pinned_issue_refuses_a_different_selection_and_keeps_its_pin() {
        let dir = TempDir::new();
        let (root, issue) = fixture(&dir);
        seed_flow(&root, FlowRef::Named("review".to_owned()), "review", 4);
        let pin = layout::pinned_workflow(&issue);
        let before = fs::read(&pin).expect("read the pin");

        let error = prepare_with_flow(&issue, Some("review"))
            .expect_err("a pinned run cannot switch flows");
        assert!(matches!(error, Error::Flow(_)), "{error}");
        let message = error.to_string();
        assert!(
            message.contains("pinned to flow `implement`"),
            "the refusal names the pinned flow: {message}"
        );
        assert!(
            message.contains("`review`"),
            "the refusal names the requested flow: {message}"
        );
        assert!(
            message.contains("cannot switch"),
            "the refusal says why: {message}"
        );
        assert_eq!(
            fs::read(&pin).expect("read the pin"),
            before,
            "a refused selection leaves the pin byte-for-byte unchanged"
        );

        let prepared = prepare(&issue).expect("the pin still prepares");
        assert_eq!(prepared.flow_id, "implement");
        assert_eq!(prepared.flow_source, FlowSource::Pinned);
        assert!(prepared.is_pinned());
    }

    #[test]
    fn a_matching_selection_keeps_the_pin_and_reads_only_it() {
        let dir = TempDir::new();
        let (root, issue) = fixture(&dir);
        // A repository flow with the same identity, at another revision, must
        // not be read for a pinned issue.
        seed_flow(&root, FlowRef::Legacy, "implement", 9);
        let pin = layout::pinned_workflow(&issue);
        let before = fs::read(&pin).expect("read the pin");

        let prepared =
            prepare_with_flow(&issue, Some("implement")).expect("a matching selection is a no-op");
        assert_eq!(prepared.flow_id, "implement");
        assert_eq!(prepared.flow_source, FlowSource::Pinned);
        assert!(prepared.is_pinned());
        assert_eq!(prepared.workflow_path, pin);
        assert_eq!(
            prepared.workflow.revision, 1,
            "the pin is the run's source, not the repository flow"
        );
        assert_eq!(
            fs::read(&pin).expect("read the pin"),
            before,
            "a matching selection leaves the pin byte-for-byte unchanged"
        );

        // Pinning again is also a no-op and never rewrites the pin.
        prepared.pin_workflow().expect("pins nothing");
        assert_eq!(fs::read(&pin).expect("read the pin"), before);
    }

    #[test]
    fn an_existing_pin_wins_over_an_unusable_repository_flow_set() {
        let dir = TempDir::new();
        let (root, issue) = fixture(&dir);
        // A duplicate identity makes repository discovery fail; a pinned issue
        // never discovers or resolves repository flows.
        seed_flow(&root, FlowRef::Legacy, "review", 2);
        seed_flow(&root, FlowRef::Named("review".to_owned()), "review", 2);
        assert!(
            crate::flows::FlowSet::discover(&root).is_err(),
            "the fixture's repository flow set is unusable"
        );

        for selected in [None, Some("implement")] {
            let prepared = prepare_with_flow(&issue, selected)
                .expect("the pin wins even when the repository flows cannot be read");
            assert_eq!(prepared.flow_source, FlowSource::Pinned);
            assert_eq!(prepared.flow_id, "implement");
            assert_eq!(prepared.workflow_path, layout::pinned_workflow(&issue));
        }
    }

    #[test]
    fn a_selected_flow_gets_the_same_enabled_step_and_skill_checks() {
        let dir = TempDir::new();
        let (root, issue) = unpinned_fixture(&dir);
        seed_flow(&root, FlowRef::Legacy, "implement", 1);
        fs::write(
            layout::named_flow_file(&root, "disabled"),
            "schema = 3\nname = \"disabled\"\nrevision = 1\n\n[[step]]\n\
             id = \"code\"\nkind = \"harness\"\nskill = \"code\"\nenabled = false\n",
        )
        .expect("a flow with nothing enabled");
        fs::write(
            layout::named_flow_file(&root, "unshipped"),
            flow_toml("unshipped", 1).replace(r#"skill = "code""#, r#"skill = "repair""#),
        )
        .expect("a flow naming an unshipped skill");

        let error = prepare_with_flow(&issue, Some("disabled"))
            .expect_err("nothing enabled in the selected flow");
        assert!(error.to_string().contains("no enabled step"), "{error}");
        assert!(
            error.to_string().contains("disabled.toml"),
            "the refusal names the selected flow's file: {error}"
        );

        let error = prepare_with_flow(&issue, Some("unshipped"))
            .expect_err("the selected flow names a skill this build does not ship");
        assert!(error.to_string().contains("`repair`"), "{error}");
        assert!(error.to_string().contains("does not ship"), "{error}");

        // The valid legacy default still prepares when the selection is absent:
        // the checks refuse the chosen flow, they do not poison the set.
        prepare(&issue).expect("the legacy default is valid");
    }

    #[test]
    fn preparation_refuses_a_feature_branch_checkout() {
        let dir = TempDir::new();
        let (root, issue) = fixture(&dir);
        run_git(&root, &["checkout", "--quiet", "-b", "feature"]);
        let error = prepare(&issue).expect_err("a feature branch is refused");
        let text = error.to_string();
        assert!(text.contains("main"), "{text}");
        assert!(text.contains("feature"), "{text}");
        assert!(text.contains("check out `main`"), "{text}");
    }

    #[test]
    fn preparation_refuses_a_detached_head() {
        let dir = TempDir::new();
        let (root, issue) = fixture(&dir);
        run_git(&root, &["checkout", "--quiet", "--detach", "HEAD"]);
        let error = prepare(&issue).expect_err("a detached HEAD is refused");
        let text = error.to_string();
        assert!(text.contains("detached HEAD"), "{text}");
        assert!(text.contains("main"), "{text}");
    }

    #[test]
    fn warnings_name_a_non_ignored_scratch_folder() {
        let dir = TempDir::new();
        let (_root, issue) = fixture(&dir);
        let prepared = prepare(&issue).expect("prepares");
        let warnings = prepared.warnings();
        assert!(
            warnings
                .iter()
                .any(|warning| warning.contains(".scratch/") && warning.contains("not ignored")),
            "a repository without .gitignore yields the early warning: {warnings:?}"
        );
    }

    #[test]
    fn missing_skills_reports_only_enabled_steps_with_unshipped_skills() {
        let workflow = Workflow::parse(
            "schema = 3\nname = \"skills\"\nrevision = 1\n\n\
             [[step]]\nid = \"one\"\nkind = \"harness\"\nskill = \"not-shipped-a\"\n\n\
             [[step]]\nid = \"off\"\nkind = \"harness\"\nskill = \"not-shipped-b\"\nenabled = false\n\n\
             [[step]]\nid = \"code\"\nkind = \"harness\"\nskill = \"code\"\n",
        )
        .expect("workflow parses");
        let missing = missing_skills(&workflow);
        assert_eq!(
            missing,
            vec![("one".to_owned(), "not-shipped-a".to_owned())],
            "one canonical rule over enabled steps"
        );
        let error = check_skills(&workflow).expect_err("unshipped skill refused");
        let text = error.to_string();
        assert!(text.contains("names the skill `not-shipped-a`"), "{text}");
        assert!(text.contains("which this build does not ship"), "{text}");
        assert!(text.contains(&skill::shipped()), "{text}");
    }

    #[test]
    fn prepare_refuses_placeholders_zero_timeouts_and_produces_collisions() {
        let cases = [
            (
                "schema = 3\nname = \"p\"\nrevision = 1\n\n[[step]]\nid = \"t\"\n\
                 kind = \"gate\"\ncommand = \"REPLACE: test command\"\n",
                "REPLACE:",
            ),
            (
                "schema = 3\nname = \"z\"\nrevision = 1\n\n[[step]]\nid = \"t\"\n\
                 kind = \"gate\"\ncommand = \"cargo test\"\ntimeout_secs = 0\n",
                "timeout_secs = 0",
            ),
            (
                "schema = 3\nname = \"c\"\nrevision = 1\n\n[[step]]\nid = \"a\"\n\
                 kind = \"harness\"\nskill = \"code\"\nproduces = \"./out.md\"\n\n\
                 [[step]]\nid = \"b\"\nkind = \"harness\"\nskill = \"review\"\nproduces = \"out.md\"\n",
                "both write",
            ),
        ];
        for (toml, needle) in cases {
            let dir = TempDir::new();
            let (_root, issue) = fixture(&dir);
            let parsed = Workflow::parse(toml).expect("parses");
            parsed
                .validate()
                .expect("Workflow::validate stays minimal (skeleton-compatible)");
            fs::write(layout::pinned_workflow(&issue), toml).expect("pin");
            let error = prepare(&issue).expect_err("prepare refuses the defect");
            assert!(
                error.to_string().contains(needle),
                "expected `{needle}` in {error}"
            );
        }
    }

    #[test]
    fn no_enabled_step_error_names_the_flow_editor_not_workflow_page() {
        let dir = TempDir::new();
        let (_root, issue) = fixture(&dir);
        fs::write(
            layout::pinned_workflow(&issue),
            "schema = 3\nname = \"implement\"\nrevision = 1\n\n[[step]]\n\
             id = \"code\"\nkind = \"harness\"\nskill = \"code\"\nenabled = false\n",
        )
        .expect("pin");
        let error = prepare(&issue).expect_err("nothing enabled");
        let text = error.to_string();
        assert!(text.contains("no enabled step"), "{text}");
        assert!(text.contains("flow editor"), "{text}");
        assert!(!text.contains("Repos › Workflow"), "{text}");
    }
}
