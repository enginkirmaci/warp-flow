//! Read-only preflight and doctor: every reason a run would refuse to start,
//! collected instead of stopping at the first one.
//!
//! The New run page, Start/Resume and `warp-flow-cli doctor` all ask the same
//! question: is this repository and flow ready for a run? This module answers
//! with a [`DoctorReport`] of [`Diagnostic`] findings — flow resolution and
//! lint, the checked-out branch, a dirty tree, `.scratch/` ignore rules, the
//! repository run lock and stale lock/cache files, gate toolchain PATH hints
//! and enabled `REPLACE:` placeholders. Each finding carries a stable code, a
//! kind, a human reason and a concrete fix hint.
//!
//! Nothing here starts a host, writes a file, takes the run lock or mutates a
//! checkout. Git is invoked with `--no-optional-locks` and `GIT_OPTIONAL_LOCKS=0`
//! so even the index is not refreshed; toolchain discovery only inspects file
//! metadata. The engine's own checks (`prepare`, `Runner::build`) remain the
//! authority that refuses a run; this module mirrors them for display before
//! the run is started.

use std::ffi::OsString;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

use crate::artifact::Document;
use crate::flows::{FlowEntry, FlowSet};
pub use crate::graph::{Diagnostic, Severity};
use crate::graph::{StepKind, Workflow};
use crate::isolation::Policy;
use crate::layout;
use crate::repo_map::{self, Ecosystem};
use crate::skill;
use crate::worktree::Repo;

/// The machine facts a read-only preflight reads.
///
/// UI and CLI callers use [`Environment::current`]; probes and tests can build
/// one explicitly so a toolchain hint is checked without touching the process
/// environment.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Environment {
    /// The `PATH` inherited by gate commands.
    pub path: OsString,
    /// The home folder used to find toolchain installs outside `PATH`.
    pub home: Option<PathBuf>,
}

impl Environment {
    /// The current process's `PATH` and home directory (`HOME`, else
    /// `USERPROFILE`).
    pub fn current() -> Self {
        Self {
            path: std::env::var_os("PATH").unwrap_or_default(),
            home: std::env::var_os("HOME")
                .or_else(|| std::env::var_os("USERPROFILE"))
                .map(PathBuf::from),
        }
    }
}

/// Everything a read-only preflight found about one repository or issue.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DoctorReport {
    /// The repository root, or the path itself when it was not a repository.
    pub root: PathBuf,
    /// The issue folder inspected, when the path named one.
    pub issue: Option<PathBuf>,
    /// The checked-out branch; `None` for a detached HEAD or an unreadable
    /// checkout.
    pub branch: Option<String>,
    /// Whether `HEAD` is detached (a branch could not be read).
    pub detached: bool,
    /// The resolved or pinned flow's identity, when one could be read.
    pub flow: Option<String>,
    /// The flow's revision, when one could be read.
    pub flow_revision: Option<u32>,
    /// The flow file the graph came from, when one could be read.
    pub flow_path: Option<PathBuf>,
    /// Collected findings, blocking first, then warnings, then notes.
    pub findings: Vec<Diagnostic>,
}

impl DoctorReport {
    /// Whether any finding blocks a run.
    pub fn has_blocking(&self) -> bool {
        self.findings
            .iter()
            .any(|finding| finding.severity.is_blocking())
    }

    /// Whether no finding blocks a run (warnings still allow a start).
    pub fn is_ok(&self) -> bool {
        !self.has_blocking()
    }

    /// How many findings block a run.
    pub fn blocking_count(&self) -> usize {
        self.findings
            .iter()
            .filter(|finding| finding.severity.is_blocking())
            .count()
    }

    /// How many findings are warnings.
    pub fn warning_count(&self) -> usize {
        self.findings
            .iter()
            .filter(|finding| finding.severity == Severity::Warning)
            .count()
    }

    /// The blocking findings, in report order.
    pub fn errors(&self) -> impl Iterator<Item = &Diagnostic> {
        self.findings
            .iter()
            .filter(|finding| finding.severity.is_blocking())
    }
}

/// Read-only preflight for an issue folder or repository, with the default
/// flow resolution.
pub fn doctor(path: impl AsRef<Path>) -> DoctorReport {
    doctor_with_flow(path, None)
}

/// Read-only preflight for an issue folder or repository, optionally selecting
/// a flow identity for an unpinned issue or a repository.
///
/// A pinned issue's own `<issue>/workflow.toml` always wins; a selection that
/// names a different flow is reported as a blocking `flow-pin-mismatch`, never
/// as a switch.
pub fn doctor_with_flow(path: impl AsRef<Path>, flow: Option<&str>) -> DoctorReport {
    doctor_with_environment(path, flow, &Environment::current())
}

/// Read-only preflight with explicit machine facts, for probes and tests.
pub fn doctor_with_environment(
    path: impl AsRef<Path>,
    flow: Option<&str>,
    environment: &Environment,
) -> DoctorReport {
    let path = path.as_ref();
    let mut report = DoctorReport {
        root: path.to_path_buf(),
        issue: None,
        branch: None,
        detached: false,
        flow: None,
        flow_revision: None,
        flow_path: None,
        findings: Vec::new(),
    };
    let repo = match Repo::open(path) {
        Ok(repo) => repo,
        Err(error) => {
            report.findings.push(Diagnostic::error(
                "not-a-repository",
                path.display().to_string(),
                error.to_string(),
                "run this check on a git repository checkout or an issue folder inside one",
            ));
            return report;
        }
    };
    report.root = repo.root.clone();
    report.issue = issue_folder(path, &repo.root);

    let mut findings = Vec::new();
    check_branch(&repo.root, &mut report, &mut findings);
    check_dirty_tree(&repo.root, &mut findings);
    check_scratch_ignored(&repo.root, &mut findings);
    let issue_for_report = report.issue.clone();
    let workflow = check_flow(
        &repo.root,
        issue_for_report.as_deref(),
        flow,
        &mut report,
        &mut findings,
    );
    check_run_lock(&repo.root, report.issue.as_deref(), &mut findings);
    check_stale_running_record(report.issue.as_deref(), &mut findings);
    if let Some(workflow) = &workflow {
        findings.extend(workflow_findings_with(&repo.root, workflow, environment));
        check_stale_gate_cache(&repo.root, report.flow_revision, &mut findings);
    } else {
        check_stale_gate_cache(&repo.root, None, &mut findings);
    }
    findings.sort_by_key(|finding| finding.severity);
    report.findings = findings;
    report
}

/// Every finding for an in-memory workflow: the flow's collected validation
/// and lint findings ([`Workflow::diagnostics`]) plus the repository- and
/// machine-dependent checks a flow editor needs for an unsaved graph: no
/// enabled step, unshipped skills, enabled `REPLACE:` placeholders enriched
/// with the detected toolchain's command, gate PATH/toolchain hints and a gate
/// `cwd` missing at the repository root.
///
/// This is read-only and starts nothing.
pub fn workflow_findings(repo_root: &Path, workflow: &Workflow) -> Vec<Diagnostic> {
    workflow_findings_with(repo_root, workflow, &Environment::current())
}

/// [`workflow_findings`] with explicit machine facts, for probes and tests.
pub fn workflow_findings_with(
    repo_root: &Path,
    workflow: &Workflow,
    environment: &Environment,
) -> Vec<Diagnostic> {
    let mut findings = workflow.diagnostics();
    if !workflow.has_enabled_step() {
        findings.push(Diagnostic::error(
            "no-enabled-step",
            workflow.name.clone(),
            format!(
                "flow `{}` has no enabled step; a run would start and immediately succeed \
                 without doing anything",
                workflow.name
            ),
            "enable at least one step in Repos › Workflow (or set `enabled = true` in the flow \
             file)",
        ));
    }
    check_skills(workflow, &mut findings);
    check_gate_tools(repo_root, workflow, environment, &mut findings);
    enrich_placeholder_fixes(repo_root, workflow, &mut findings);
    findings.sort_by_key(|finding| finding.severity);
    findings
}

/// Whether `path` names an issue folder rather than the repository itself.
fn issue_folder(path: &Path, root: &Path) -> Option<PathBuf> {
    let canonical = path.canonicalize().unwrap_or_else(|_| path.to_path_buf());
    let root = root.canonicalize().unwrap_or_else(|_| root.to_path_buf());
    if canonical == root {
        return None;
    }
    let relative = canonical.strip_prefix(&root).ok()?;
    let components: Vec<_> = relative.components().collect();
    let in_scratch = components
        .first()
        .is_some_and(|component| component.as_os_str() == ".scratch")
        && components.len() >= 2;
    let has_marker = layout::pinned_workflow(&canonical).is_file()
        || canonical.join("spec.md").is_file()
        || canonical.join("run.md").is_file();
    (in_scratch || has_marker).then_some(path.to_path_buf())
}

/// Read the checked-out branch and report anything other than `main`.
fn check_branch(root: &Path, report: &mut DoctorReport, findings: &mut Vec<Diagnostic>) {
    match git_output(root, &["symbolic-ref", "--short", "-q", "HEAD"]) {
        Ok(output) if output.status.success() => {
            let branch = String::from_utf8_lossy(&output.stdout).trim().to_owned();
            if branch.is_empty() {
                report.detached = true;
                findings.push(Diagnostic::error(
                    "branch-not-main",
                    "HEAD".to_owned(),
                    format!(
                        "the repository checkout {} is on a detached HEAD, not `main`; \
                         warp-flow starts only on `main` — check out `main` and start again",
                        root.display()
                    ),
                    format!(
                        "check out `main` (`git -C {} checkout main`) and start again",
                        root.display()
                    ),
                ));
            } else {
                let report_branch = branch.clone();
                if branch != "main" {
                    findings.push(Diagnostic::error(
                        "branch-not-main",
                        branch.clone(),
                        format!(
                            "the repository checkout {} is on branch `{branch}`, not `main`; \
                             warp-flow starts only on `main` — check out `main` and start again",
                            root.display()
                        ),
                        format!(
                            "check out `main` (`git -C {} checkout main`) and start again",
                            root.display()
                        ),
                    ));
                }
                report.branch = Some(report_branch);
            }
        }
        Ok(_) => {
            report.detached = true;
            findings.push(Diagnostic::error(
                "branch-not-main",
                "HEAD".to_owned(),
                format!(
                    "the repository checkout {} is on a detached HEAD, not `main`; \
                     warp-flow starts only on `main` — check out `main` and start again",
                    root.display()
                ),
                format!(
                    "check out `main` (`git -C {} checkout main`) and start again",
                    root.display()
                ),
            ));
        }
        Err(error) => {
            findings.push(Diagnostic::error(
                "git-failed",
                root.display().to_string(),
                error,
                "ensure `git` is installed and the checkout is readable (`git -C <repo> status` \
                 must work)",
            ));
        }
    }
}

/// Report dirty paths outside `.scratch/`.
fn check_dirty_tree(root: &Path, findings: &mut Vec<Diagnostic>) {
    match git_output(root, &["status", "--porcelain", "-z"]) {
        Ok(output) if output.status.success() => {
            let status = String::from_utf8_lossy(&output.stdout);
            for path in crate::prepare::dirty_entries(&status) {
                if crate::prepare::is_engine_path(&path) {
                    continue;
                }
                findings.push(Diagnostic::error(
                    "dirty-tree",
                    path.display().to_string(),
                    format!(
                        "the working tree has uncommitted changes outside the issue folders under \
                         `.scratch/`: {}; commit or stash them before a run starts",
                        path.display()
                    ),
                    format!(
                        "commit or stash `{}` (or move it under `.scratch/`); a run refuses a \
                         dirty tree outside `.scratch/`",
                        path.display()
                    ),
                ));
            }
        }
        Ok(output) => {
            findings.push(Diagnostic::error(
                "git-failed",
                root.display().to_string(),
                format!(
                    "git could not read the working tree in {}: {}",
                    root.display(),
                    git_reason(&output)
                ),
                "make sure the checkout is readable and no stale `index.lock` exists",
            ));
        }
        Err(error) => findings.push(Diagnostic::error(
            "git-failed",
            root.display().to_string(),
            error,
            "ensure `git` is installed and the checkout is readable",
        )),
    }
}

/// Report the consequence of the repository's `.scratch/` ignore rule.
///
/// One state is the trap and the other the suite's standard setup: an ignored
/// `.scratch/` makes the engine's two issue-folder commit points stage nothing
/// because `git add` skips ignored paths (a warning with its fix), while an
/// unignored `.scratch/` is what the protocol expects — the engine publishes
/// run records with its commits — so that state is a note only. Neither
/// refuses a start.
fn check_scratch_ignored(root: &Path, findings: &mut Vec<Diagnostic>) {
    let Ok(output) = git_output(root, &["check-ignore", "-q", "--", ".scratch"]) else {
        return;
    };
    if output.status.success() {
        findings.push(Diagnostic::warning(
            "scratch-ignored",
            ".scratch".to_owned(),
            format!(
                "`.scratch/` is ignored in {}; `git add` stages nothing for the issue folder, so \
                 the engine's `flow: issue` and `flow: done` commits silently skip and run \
                 records stay local",
                root.display()
            ),
            "to have the engine commit the issue folder, stop ignoring `.scratch/` (or track the \
             issue folder); if records should stay local, leave it ignored and expect those \
             commits to stage nothing",
        ));
        return;
    }
    findings.push(Diagnostic::info(
        "scratch-not-ignored",
        ".scratch".to_owned(),
        format!(
            "`.scratch/` is not ignored in {}, the protocol's standard setup: the engine commits \
             the issue folder under `.scratch/` to `main` at its two record points",
            root.display()
        ),
        "nothing to do — this is how run records are committed; ignore `.scratch/` only if \
         records should stay local, and expect the engine's record commits to stage nothing",
    ));
}

/// Resolve the flow for an issue or repository, reporting broken flows and
/// policy problems without stopping at the first one.
fn check_flow(
    root: &Path,
    issue: Option<&Path>,
    selection: Option<&str>,
    report: &mut DoctorReport,
    findings: &mut Vec<Diagnostic>,
) -> Option<Workflow> {
    if let Some(issue) = issue {
        let pin = layout::pinned_workflow(issue);
        if pin.is_file() {
            let text = match fs::read_to_string(&pin) {
                Ok(text) => text,
                Err(error) => {
                    findings.push(Diagnostic::error(
                        "pinned-flow-unreadable",
                        pin.display().to_string(),
                        format!(
                            "the pinned workflow {} could not be read: {error}",
                            pin.display()
                        ),
                        "restore read permission or the pinned copy, or remove the pin to resolve \
                         the repository flow again",
                    ));
                    return None;
                }
            };
            let workflow = match Workflow::parse(&text) {
                Ok(workflow) => workflow,
                Err(error) => {
                    findings.push(Diagnostic::error(
                        "pinned-flow-parse",
                        pin.display().to_string(),
                        format!(
                            "the pinned workflow {} does not parse: {}",
                            pin.display(),
                            workflow_error_reason(&error)
                        ),
                        "fix the pinned TOML or restore the revision copied from the flow; \
                         `warp-flow-cli lint <pin>` lists every finding",
                    ));
                    return None;
                }
            };
            if let Some(selected) = selection
                && selected != workflow.name.as_str()
            {
                findings.push(Diagnostic::error(
                    "flow-pin-mismatch",
                    workflow.name.clone(),
                    format!(
                        "the issue is already pinned to flow `{}` at {}; the requested flow \
                         `{selected}` does not match it, and a pinned run cannot switch flows",
                        workflow.name,
                        pin.display()
                    ),
                    format!(
                        "use the pinned flow `{}` (or start a new run to use `{selected}`)",
                        workflow.name
                    ),
                ));
            }
            report.flow = Some(workflow.name.clone());
            report.flow_revision = Some(workflow.revision);
            report.flow_path = Some(pin);
            check_pinned_policies(issue, &workflow, findings);
            return Some(workflow);
        }
    }

    let set = match FlowSet::discover(root) {
        Ok(set) => set,
        Err(error) => {
            findings.push(Diagnostic::error(
                "flow-set",
                layout::dir(root).display().to_string(),
                format!(
                    "the repository's flow set in {} could not be read: {error}",
                    layout::dir(root).display()
                ),
                "fix duplicate flow identities or unreadable flow files under `.flow/`",
            ));
            return None;
        }
    };
    for problem in set.policy_problems() {
        findings.push(Diagnostic::warning(
            "agent-policy-problem",
            ".flow/agents".to_owned(),
            problem.clone(),
            "fix or remove the policy file under `.flow/agents/`",
        ));
    }
    let resolved = set.resolve(selection);
    let broken: Vec<_> = set
        .entries()
        .iter()
        .filter(|entry| entry.problem.is_some())
        .collect();
    match resolved {
        Ok(resolved) => {
            for entry in &broken {
                let (_, diagnostics) = broken_flow_diagnostics(entry, Severity::Warning);
                findings.extend(diagnostics);
            }
            if let Some(entry) = set.flow(&resolved.id)
                && let Some(problem) = &entry.policy_problem
            {
                findings.push(Diagnostic::warning(
                    "agent-policy-problem",
                    entry.path.display().to_string(),
                    problem.clone(),
                    "fix the flow's agent policy or remove it under `.flow/agents/`",
                ));
            }
            report.flow = Some(resolved.id);
            report.flow_revision = Some(resolved.workflow.revision);
            report.flow_path = Some(resolved.path);
            Some(resolved.workflow)
        }
        Err(error) => {
            let message = error.to_string();
            let chosen = match selection {
                Some(id) => set.flow(id),
                None => set
                    .legacy()
                    .or_else(|| (set.entries().len() == 1).then(|| &set.entries()[0])),
            };
            let mut chosen_workflow = None;
            for entry in &broken {
                if chosen.is_some_and(|candidate| candidate.path == entry.path) {
                    // The chosen broken flow is returned below so the caller's
                    // workflow lint collects every validation and lint finding
                    // for it, not only the first refusal discovery recorded.
                    match flow_file_report(&entry.path) {
                        Err(diagnostic) => findings.push(diagnostic),
                        Ok(workflow) => {
                            if !entry_problem_is_collected(entry, &workflow) {
                                findings.push(Diagnostic::error(
                                    "flow-broken",
                                    entry.path.display().to_string(),
                                    format!(
                                        "flow `{}` at {} is broken: {}",
                                        entry.label(),
                                        entry.path.display(),
                                        entry.problem.as_deref().unwrap_or("unknown problem")
                                    ),
                                    format!(
                                        "fix the flow file; `warp-flow-cli lint {}` lists every \
                                         finding",
                                        entry.path.display()
                                    ),
                                ));
                            }
                            chosen_workflow = Some(workflow);
                        }
                    }
                } else {
                    let (_, diagnostics) = broken_flow_diagnostics(entry, Severity::Error);
                    findings.extend(diagnostics);
                }
            }
            if message.contains("is broken") && !broken.is_empty() {
                if let (Some(workflow), Some(entry)) = (&chosen_workflow, chosen) {
                    report.flow = Some(workflow.name.clone());
                    report.flow_revision = Some(workflow.revision);
                    report.flow_path = Some(entry.path.clone());
                }
                return chosen_workflow;
            }
            let available = set
                .entries()
                .iter()
                .map(|entry| entry.label())
                .collect::<Vec<_>>()
                .join(", ");
            let (code, fix) = if message.contains("no flow files") {
                (
                    "flow-missing",
                    "add a flow under `.flow/` (`.flow/workflow.toml` is the legacy default, \
                     `.flow/<id>.toml` a named flow)"
                        .to_owned(),
                )
            } else if message.contains("multiple flows exist") {
                (
                    "flow-ambiguous",
                    format!(
                        "pass `--flow <id>` or add a legacy `.flow/workflow.toml`; available \
                         flows: {available}"
                    ),
                )
            } else if message.contains("no flow named") {
                (
                    "flow-unknown",
                    format!("pass a flow that exists: {available}"),
                )
            } else {
                (
                    "flow-unresolved",
                    "fix the flow file named in the reason, or pass `--flow <id>` for a valid \
                     flow"
                        .to_owned(),
                )
            };
            findings.push(Diagnostic::error(
                code,
                root.display().to_string(),
                message,
                fix,
            ));
            if let (Some(workflow), Some(entry)) = (&chosen_workflow, chosen) {
                report.flow = Some(workflow.name.clone());
                report.flow_revision = Some(workflow.revision);
                report.flow_path = Some(entry.path.clone());
            }
            chosen_workflow
        }
    }
}

/// Read one repository flow file, or report why it cannot even parse.
fn flow_file_report(path: &Path) -> Result<Workflow, Diagnostic> {
    let text = fs::read_to_string(path).map_err(|error| {
        Diagnostic::error(
            "flow-unreadable",
            path.display().to_string(),
            format!(
                "the flow file {} could not be read: {error}",
                path.display()
            ),
            "restore read permission or the flow file path",
        )
    })?;
    Workflow::parse(&text).map_err(|error| {
        Diagnostic::error(
            "flow-parse",
            path.display().to_string(),
            format!(
                "the flow file {} does not parse: {}",
                path.display(),
                workflow_error_reason(&error)
            ),
            "fix the TOML syntax or unsupported field named in the reason",
        )
    })
}

/// Whether the workflow's own collected diagnostics already contain the
/// problem discovery recorded for its entry.
fn entry_problem_is_collected(entry: &FlowEntry, workflow: &Workflow) -> bool {
    let Some(problem) = entry.problem.as_deref() else {
        return true;
    };
    let reason = problem
        .strip_prefix("invalid workflow: ")
        .unwrap_or(problem);
    workflow
        .diagnostics()
        .iter()
        .any(|finding| finding.severity.is_blocking() && finding.message == reason)
}

/// Parse a broken flow file and collect its own findings at `severity`.
fn broken_flow_diagnostics(
    entry: &FlowEntry,
    severity: Severity,
) -> (Option<Workflow>, Vec<Diagnostic>) {
    let mut findings = Vec::new();
    let workflow = match flow_file_report(&entry.path) {
        Ok(workflow) => workflow,
        Err(mut diagnostic) => {
            diagnostic.severity = severity;
            findings.push(diagnostic);
            return (None, findings);
        }
    };
    let covered = entry_problem_is_collected(entry, &workflow);
    for mut diagnostic in workflow.diagnostics() {
        if severity == Severity::Warning && diagnostic.severity.is_blocking() {
            diagnostic.severity = Severity::Warning;
        }
        findings.push(diagnostic);
    }
    if !covered && let Some(problem) = &entry.problem {
        let message = format!(
            "flow `{}` at {} is broken: {problem}",
            entry.label(),
            entry.path.display()
        );
        let fix = format!(
            "fix the flow file; `warp-flow-cli lint {}` lists every finding",
            entry.path.display()
        );
        findings.push(if severity.is_blocking() {
            Diagnostic::error(
                "flow-broken",
                entry.path.display().to_string(),
                message,
                fix,
            )
        } else {
            Diagnostic::warning(
                "flow-broken",
                entry.path.display().to_string(),
                message,
                fix,
            )
        });
    }
    (Some(workflow), findings)
}

/// Check the issue's pinned agent policies, mirroring `prepare`'s checks.
fn check_pinned_policies(issue: &Path, workflow: &Workflow, findings: &mut Vec<Diagnostic>) {
    let folder = layout::pinned_agents_dir(issue);
    let read = match fs::read_dir(&folder) {
        Ok(read) => read,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return,
        Err(error) if error.kind() == std::io::ErrorKind::NotADirectory => {
            findings.push(Diagnostic::error(
                "pinned-policy",
                folder.display().to_string(),
                format!(
                    "the pinned agent policy folder {} is not a directory",
                    folder.display()
                ),
                "remove the file or make `<issue>/agents` a directory of policy `.toml` files",
            ));
            return;
        }
        Err(error) => {
            findings.push(Diagnostic::error(
                "pinned-policy",
                folder.display().to_string(),
                format!(
                    "the pinned agent policy folder {} could not be read: {error}",
                    folder.display()
                ),
                "restore read permission on `<issue>/agents` or remove the folder",
            ));
            return;
        }
    };
    let mut policies = 0usize;
    for item in read.flatten() {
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
        let policy = match Policy::read(&path) {
            Ok(policy) => policy,
            Err(error) => {
                findings.push(Diagnostic::error(
                    "pinned-policy",
                    path.display().to_string(),
                    format!(
                        "the pinned agent policy at {} is invalid: {error}",
                        path.display()
                    ),
                    "fix the pinned policy or remove it from `<issue>/agents/`",
                ));
                continue;
            }
        };
        policies += 1;
        if path.file_stem().and_then(|stem| stem.to_str()) != Some(policy.agent.as_str()) {
            findings.push(Diagnostic::error(
                "pinned-policy",
                path.display().to_string(),
                format!(
                    "the pinned agent policy at {} has the wrong file name; it must be \
                     `<agent-id>.toml` for agent `{}`",
                    path.display(),
                    policy.agent
                ),
                "rename the pinned policy to `<agent-id>.toml` or remove the wrong file",
            ));
            continue;
        }
        if let Err(error) = policy.validate(workflow, &workflow.name) {
            findings.push(Diagnostic::error(
                "pinned-policy",
                path.display().to_string(),
                format!(
                    "the pinned agent policy at {} does not match the pinned flow: {error}",
                    path.display()
                ),
                "fix the pinned policy's flow/steps or remove it from `<issue>/agents/`",
            ));
        }
    }
    if policies > 1 {
        findings.push(Diagnostic::error(
            "pinned-policy",
            folder.display().to_string(),
            format!(
                "the issue pins more than one agent policy under {}; one flow has one agent",
                folder.display()
            ),
            "keep one `<agent-id>.toml` under `<issue>/agents/`",
        ));
    }
}

/// Report the repository's live run lock or a leftover lock file.
fn check_run_lock(root: &Path, issue: Option<&Path>, findings: &mut Vec<Diagnostic>) {
    let fallback = issue.unwrap_or(root);
    if let Some(owner) = crate::lock::run_driver(Some(root), fallback) {
        let lock_path = lock_path(root);
        findings.push(Diagnostic::error(
            "repo-busy",
            lock_path.display().to_string(),
            format!(
                "another warp-flow process is already driving this repository ({owner}); stop \
                 it before starting another run"
            ),
            format!(
                "wait for that run to finish or stop it; the kernel releases the lock at {} when \
                 the process exits",
                lock_path.display()
            ),
        ));
        return;
    }
    let lock_path = lock_path(root);
    if lock_path.is_file() {
        findings.push(Diagnostic::warning(
            "stale-lock-file",
            lock_path.display().to_string(),
            format!(
                "the run lock file {} exists but no process holds it; the kernel releases a lock \
                 on exit, so this is a leftover file",
                lock_path.display()
            ),
            format!(
                "no removal is needed for a new run to take the lock; remove {} to tidy up if you \
                 like",
                lock_path.display()
            ),
        ));
    }
}

/// Report a `status: running` record with no live run driver.
fn check_stale_running_record(issue: Option<&Path>, findings: &mut Vec<Diagnostic>) {
    let Some(issue) = issue else {
        return;
    };
    let Ok(record) = Document::read(issue.join("run.md")) else {
        return;
    };
    if record.front.get("status") != Some("running") {
        return;
    }
    let issue_for_lock = issue;
    let repo = match Repo::open(issue) {
        Ok(repo) => Some(repo),
        Err(_) => None,
    };
    let busy = crate::lock::run_driver(
        repo.as_ref().map(|repo| repo.root.as_path()),
        issue_for_lock,
    )
    .is_some();
    if busy {
        return;
    }
    findings.push(Diagnostic::warning(
        "stale-running-record",
        issue.display().to_string(),
        format!(
            "{} records `status: running` but no warp-flow process holds the run lock; the run \
             stopped before writing a closing status",
            issue.display()
        ),
        "Resume the run (or run `warp-flow-cli run <issue>`) to take over the record; the next \
         write clears `running:`",
    ));
}

/// Report remaining gate cache entries that cannot vouch for the current flow
/// revision.
fn check_stale_gate_cache(root: &Path, flow_revision: Option<u32>, findings: &mut Vec<Diagnostic>) {
    let Some(common) = git_common_dir(root) else {
        return;
    };
    let cache = common.join("warp-flow-cache").join("gate-tree");
    let Ok(read) = fs::read_dir(&cache) else {
        return;
    };
    let mut names: Vec<String> = read
        .flatten()
        .filter_map(|entry| entry.file_name().to_str().map(str::to_owned))
        .filter(|name| name.starts_with("task-"))
        .collect();
    names.sort();
    let proof_names: Vec<&String> = names
        .iter()
        .filter(|name| !name.ends_with(".hit"))
        .collect();
    for name in &proof_names {
        let path = cache.join(name);
        let task = name.trim_start_matches("task-");
        let text = match fs::read_to_string(&path) {
            Ok(text) => text,
            Err(error) => {
                findings.push(Diagnostic::warning(
                    "stale-gate-cache",
                    path.display().to_string(),
                    format!(
                        "cached gate proof {} for task {task} could not be read: {error}",
                        path.display()
                    ),
                    cache_fix(&cache),
                ));
                continue;
            }
        };
        let proof_revision = serde_json::from_str::<serde_json::Value>(&text)
            .ok()
            .and_then(|value| value.get("revision").and_then(|revision| revision.as_u64()));
        match (flow_revision, proof_revision) {
            (Some(current), Some(proof)) if proof == u64::from(current) => {}
            (Some(current), Some(proof)) => {
                findings.push(Diagnostic::warning(
                    "stale-gate-cache",
                    path.display().to_string(),
                    format!(
                        "cached gate proof for task {task} is from flow revision {proof}, but the \
                         current flow is revision {current}; stale entries never vouch for a gate \
                         on another revision"
                    ),
                    cache_fix(&cache),
                ));
            }
            (Some(current), None) => {
                findings.push(Diagnostic::warning(
                    "stale-gate-cache",
                    path.display().to_string(),
                    format!(
                        "cached gate proof for task {task} is unreadable or from an older engine \
                         (the current flow is revision {current}); it cannot vouch for a gate"
                    ),
                    cache_fix(&cache),
                ));
            }
            (None, Some(proof)) => {
                findings.push(Diagnostic::warning(
                    "stale-gate-cache",
                    path.display().to_string(),
                    format!(
                        "cached gate proof for task {task} is left over from flow revision \
                         {proof}; the flow revision could not be read to check it"
                    ),
                    cache_fix(&cache),
                ));
            }
            (None, None) => {
                findings.push(Diagnostic::warning(
                    "stale-gate-cache",
                    path.display().to_string(),
                    format!(
                        "cached gate proof for task {task} is unreadable or from an older engine"
                    ),
                    cache_fix(&cache),
                ));
            }
        }
    }
    for name in names.iter().filter(|name| name.ends_with(".hit")) {
        let base = name.strip_suffix(".hit").unwrap_or(name);
        if proof_names.iter().any(|proof| *proof == base) {
            continue;
        }
        let path = cache.join(name);
        findings.push(Diagnostic::warning(
            "stale-gate-cache",
            path.display().to_string(),
            format!(
                "gate cache hit note {} has no matching gate proof; it is a leftover from an \
                 earlier merge",
                path.display()
            ),
            cache_fix(&cache),
        ));
    }
}

/// The fix hint for stale gate cache entries.
fn cache_fix(cache: &Path) -> String {
    format!(
        "remove {} (run cleanup clears it after approve-result), or leave it; the merge queue \
         only trusts a proof matching the current flow revision and tree",
        cache.display()
    )
}

/// Report enabled harness steps whose skill this build does not ship.
fn check_skills(workflow: &Workflow, findings: &mut Vec<Diagnostic>) {
    for step in workflow.enabled_steps() {
        if step.kind != StepKind::Harness {
            continue;
        }
        let Some(name) = step
            .skill
            .as_deref()
            .filter(|skill| !skill.trim().is_empty())
        else {
            continue;
        };
        if skill::document(name).is_none() {
            findings.push(Diagnostic::error(
                "skill-missing",
                step.id.clone(),
                format!(
                    "step `{}` names the skill `{name}`, which this build does not ship; it ships: \
                     {}",
                    step.id,
                    skill::shipped()
                ),
                format!(
                    "set `skill` on step `{}` to a shipped skill ({}) or disable the step",
                    step.id,
                    skill::shipped()
                ),
            ));
        }
    }
}

/// Append detected-toolchain suggestions to placeholder and missing-command
/// fixes so a person knows what to write.
fn enrich_placeholder_fixes(root: &Path, workflow: &Workflow, findings: &mut [Diagnostic]) {
    let suggestions = gate_suggestions(root);
    let Some(first) = suggestions.first() else {
        return;
    };
    for finding in findings {
        if finding.code != "replace-placeholder" && finding.code != "gate-no-command" {
            continue;
        }
        let Some(step) = workflow.step(&finding.subject) else {
            continue;
        };
        let Some(command) = gate_role_command(first, &step.id) else {
            continue;
        };
        finding.fix.push_str(&format!(
            "; detected {} toolchain: a {} gate can run `{command}` (verify it against the \
             repository's own docs/CI)",
            first.ecosystem,
            role_word(&step.id)
        ));
    }
}

/// The lowercase role word named by a gate step id.
fn role_word(step_id: &str) -> &'static str {
    let id = step_id.to_ascii_lowercase();
    if id.contains("format") || id.contains("fmt") {
        "format"
    } else if id.contains("lint")
        || id.contains("vet")
        || id.contains("build")
        || id.contains("check")
    {
        "lint"
    } else {
        "test"
    }
}

/// Check enabled gates' commands for toolchain binaries missing from the PATH
/// they inherit, and for a gate cwd that is missing at the repository root.
fn check_gate_tools(
    root: &Path,
    workflow: &Workflow,
    environment: &Environment,
    findings: &mut Vec<Diagnostic>,
) {
    let mut path_dirs: Vec<PathBuf> = Vec::new();
    if let Some(prefix) = workflow.env.get("PATH") {
        for dir in std::env::split_paths(prefix) {
            path_dirs.push(if dir.is_absolute() {
                dir
            } else {
                root.join(dir)
            });
        }
    }
    for dir in std::env::split_paths(&environment.path) {
        path_dirs.push(if dir.is_absolute() {
            dir
        } else {
            root.join(dir)
        });
    }
    for step in workflow.enabled_steps() {
        if step.kind != StepKind::Gate {
            continue;
        }
        if let Some(cwd) = step.cwd.as_deref()
            && cwd != "."
            && !root.join(cwd).is_dir()
        {
            findings.push(Diagnostic::warning(
                "gate-cwd-missing",
                step.id.clone(),
                format!(
                    "gate step `{}` runs in `{cwd}`, which is not a folder at the repository root \
                     now; the gate will fail unless an earlier step creates it",
                    step.id
                ),
                format!(
                    "create `{cwd}` or point the gate's `cwd` at a folder in the repository (for \
                     example `.`)"
                ),
            ));
        }
        let Some(command) = effective_command(step) else {
            continue;
        };
        let mut tools = gate_tools(command);
        tools.sort();
        tools.dedup();
        for tool in tools {
            if find_in_dirs(&path_dirs, &tool).is_some() {
                continue;
            }
            let fallbacks = fallback_dirs(&tool, environment.home.as_deref());
            if let Some(found) = find_in_dirs(&fallbacks, &tool) {
                let folder = found
                    .parent()
                    .map(Path::to_path_buf)
                    .unwrap_or_else(|| found.clone());
                let path_hint = format!(
                    "add `PATH = \"{}\"` to the flow's top-level `[env]` table (it is prepended to \
                     the inherited PATH)",
                    folder.display()
                );
                #[cfg(unix)]
                let fix = format!(
                    "{path_hint}, or prefix the command with `export PATH=\"{0}:$PATH\";`",
                    folder.display()
                );
                #[cfg(not(unix))]
                let fix = path_hint;
                findings.push(Diagnostic::error(
                    "gate-path-missing",
                    step.id.clone(),
                    format!(
                        "gate step `{}` runs `{tool}`, which is not on the PATH gates inherit, but \
                         it exists at {}; the gate will exit 127 unless the flow puts its folder \
                         on PATH",
                        step.id,
                        found.display()
                    ),
                    fix,
                ));
            } else {
                findings.push(Diagnostic::warning(
                    "gate-tool-missing",
                    step.id.clone(),
                    format!(
                        "gate step `{}` runs `{tool}`, which is not on the PATH gates inherit and \
                         was not found in the standard toolchain folders",
                        step.id
                    ),
                    format!(
                        "install `{tool}` or add its toolchain folder to the flow's `[env]` PATH"
                    ),
                ));
            }
        }
    }
}

/// One gate command recipe suggested by the ecosystems detected in a repository.
///
/// The recipes are the starting points from `docs/flow-example/GUIDE.md`; the
/// repository's own docs, manifests and CI still win.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GateSuggestion {
    /// The ecosystem's label, such as `Rust / Cargo`.
    pub ecosystem: &'static str,
    /// The format check recipe.
    pub format: &'static str,
    /// The lint or build check recipe.
    pub lint: &'static str,
    /// The test recipe.
    pub test: &'static str,
}

/// Gate recipes for the ecosystems detected from the repository's manifests,
/// in `repo_map` order.
pub fn gate_suggestions(repo_root: &Path) -> Vec<GateSuggestion> {
    repo_map::detect_ecosystems(repo_root)
        .into_iter()
        .map(|ecosystem| match ecosystem {
            Ecosystem::Rust => GateSuggestion {
                ecosystem: "Rust / Cargo",
                format: "cargo fmt --all --check",
                lint: "cargo clippy --locked --all-targets -- -D warnings",
                test: "cargo test --locked",
            },
            Ecosystem::TypeScript => GateSuggestion {
                ecosystem: "Node / TypeScript",
                format: "npm run format -- --check",
                lint: "npm run lint",
                test: "npm test",
            },
            Ecosystem::Python => GateSuggestion {
                ecosystem: "Python",
                format: "ruff format --check .",
                lint: "ruff check .",
                test: "pytest",
            },
            Ecosystem::Go => GateSuggestion {
                ecosystem: "Go",
                format: "test -z \"$(gofmt -l .)\"",
                lint: "go vet ./...",
                test: "go test ./...",
            },
            Ecosystem::DotNet => GateSuggestion {
                ecosystem: ".NET / C#",
                format: "dotnet format --verify-no-changes",
                lint: "dotnet build --warnaserror",
                test: "dotnet test",
            },
        })
        .collect()
}

/// A suggested gate command for a repository and a step id that names its
/// role (`format`/`fmt`, `lint`/`vet`/`build`/`check`, `test`), derived from
/// the detected toolchain. Returns `None` when the role cannot be inferred or
/// no ecosystem is detected.
pub fn suggested_gate_command(repo_root: &Path, step_id: &str) -> Option<String> {
    let suggestions = gate_suggestions(repo_root);
    let first = suggestions.first()?;
    gate_role_command(first, step_id).map(str::to_owned)
}

/// Pick the recipe matching the step id's role, if any.
fn gate_role_command<'a>(suggestion: &'a GateSuggestion, step_id: &str) -> Option<&'a str> {
    let id = step_id.to_ascii_lowercase();
    if id.contains("format") || id.contains("fmt") {
        Some(suggestion.format)
    } else if id.contains("lint")
        || id.contains("vet")
        || id.contains("build")
        || id.contains("check")
    {
        Some(suggestion.lint)
    } else if id.contains("test") {
        Some(suggestion.test)
    } else {
        None
    }
}

/// The command an enabled gate runs on this platform, trimmed.
fn effective_command(step: &crate::graph::Step) -> Option<&str> {
    if step.kind != StepKind::Gate {
        return None;
    }
    let windows = step
        .command_windows
        .as_deref()
        .filter(|command| !command.trim().is_empty());
    let selected = if cfg!(windows) {
        windows.or(step.command.as_deref())
    } else {
        step.command.as_deref()
    };
    selected
        .map(str::trim)
        .filter(|command| !command.is_empty())
}

/// Toolchain binaries this doctor knows how to locate outside `PATH`.
fn is_known_tool(word: &str) -> bool {
    let lower = word.to_ascii_lowercase();
    if lower.starts_with("python")
        && lower
            .chars()
            .skip("python".len())
            .all(|character| character.is_ascii_digit() || character == '.')
    {
        return true;
    }
    matches!(
        lower.as_str(),
        "cargo"
            | "rustc"
            | "rustup"
            | "rustfmt"
            | "clippy-driver"
            | "cargo-nextest"
            | "dotnet"
            | "node"
            | "npm"
            | "npx"
            | "pnpm"
            | "yarn"
            | "bun"
            | "tsc"
            | "deno"
            | "pytest"
            | "ruff"
            | "mypy"
            | "pip"
            | "pip3"
            | "uv"
            | "poetry"
            | "go"
            | "gofmt"
            | "golangci-lint"
    )
}

/// Every known toolchain command invoked by a shell command line.
fn gate_tools(command: &str) -> Vec<String> {
    let mut tools = Vec::new();
    for word in command_words(command) {
        let name = word.strip_suffix(".exe").unwrap_or(&word);
        if name.is_empty() || name.starts_with('-') || name.contains(['/', '\\', '$', '`', '=']) {
            continue;
        }
        if matches!(
            name,
            "export"
                | "set"
                | "unset"
                | "if"
                | "then"
                | "else"
                | "elif"
                | "fi"
                | "for"
                | "do"
                | "done"
                | "while"
                | "case"
                | "esac"
                | "echo"
                | "printf"
                | "true"
                | "false"
                | "test"
                | "cd"
                | "command"
                | "exec"
                | "env"
        ) {
            continue;
        }
        if is_known_tool(name) {
            tools.push(name.to_owned());
        }
    }
    tools
}

/// Rough shell word splitting: whitespace and shell separators break words,
/// quotes group, `#` at a word start begins a comment.
fn command_words(command: &str) -> Vec<String> {
    let mut words = Vec::new();
    let mut current = String::new();
    let mut quote: Option<char> = None;
    let mut chars = command.chars();
    while let Some(character) = chars.next() {
        match quote {
            Some(open) => {
                if character == open {
                    quote = None;
                } else {
                    current.push(character);
                }
            }
            None => match character {
                '\'' | '"' => quote = Some(character),
                '#' if current.is_empty() => {
                    for comment in chars.by_ref() {
                        if comment == '\n' {
                            break;
                        }
                    }
                }
                ' ' | '\t' | '\n' | '\r' | ';' | '|' | '&' | '(' | ')' | '<' | '>' => {
                    if !current.is_empty() {
                        words.push(std::mem::take(&mut current));
                    }
                }
                _ => current.push(character),
            },
        }
    }
    if !current.is_empty() {
        words.push(current);
    }
    words
}

/// The toolchain family a tool belongs to, for locating its fallback folders.
fn tool_family(tool: &str) -> ToolFamily {
    let lower = tool.to_ascii_lowercase();
    match lower.as_str() {
        "cargo" | "rustc" | "rustup" | "rustfmt" | "clippy-driver" | "cargo-nextest" => {
            ToolFamily::Rust
        }
        "node" | "npm" | "npx" | "pnpm" | "yarn" | "bun" | "tsc" | "deno" => ToolFamily::Node,
        "pytest" | "ruff" | "mypy" | "pip" | "pip3" | "uv" | "poetry" => ToolFamily::Python,
        "dotnet" => ToolFamily::DotNet,
        "go" | "gofmt" | "golangci-lint" => ToolFamily::Go,
        _ if lower.starts_with("python") => ToolFamily::Python,
        _ => ToolFamily::Other,
    }
}

/// A toolchain family.
enum ToolFamily {
    Rust,
    Node,
    Python,
    DotNet,
    Go,
    Other,
}

/// Folders a toolchain commonly installs into outside `PATH`.
fn fallback_dirs(tool: &str, home: Option<&Path>) -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    let mut add = |dir: PathBuf| {
        if !dirs.contains(&dir) {
            dirs.push(dir);
        }
    };
    if let Some(home) = home {
        add(home.join(".local/bin"));
        add(home.join("bin"));
        add(home.join(".local/share/mise/shims"));
        match tool_family(tool) {
            ToolFamily::Rust => add(home.join(".cargo/bin")),
            ToolFamily::Node => {
                add(home.join(".npm-global/bin"));
                add(home.join(".bun/bin"));
                add(home.join(".volta/bin"));
                if let Ok(read) = fs::read_dir(home.join(".nvm/versions/node")) {
                    let mut versions: Vec<PathBuf> = read
                        .flatten()
                        .map(|entry| entry.path().join("bin"))
                        .collect();
                    versions.sort();
                    for dir in versions {
                        add(dir);
                    }
                }
            }
            ToolFamily::Python => {
                add(home.join(".pyenv/shims"));
                add(home.join(".local/share/uv/tools"));
            }
            ToolFamily::DotNet => {
                add(home.join(".dotnet"));
                add(home.join(".dotnet/tools"));
            }
            ToolFamily::Go => add(home.join("go/bin")),
            ToolFamily::Other => {}
        }
    }
    add(PathBuf::from("/usr/local/bin"));
    add(PathBuf::from("/opt/homebrew/bin"));
    add(PathBuf::from("/usr/local/go/bin"));
    dirs
}

/// Find an executable `tool` in `dirs`, in order.
fn find_in_dirs(dirs: &[PathBuf], tool: &str) -> Option<PathBuf> {
    dirs.iter().find_map(|dir| executable_in_dir(dir, tool))
}

/// Find an executable `tool` in one folder.
fn executable_in_dir(dir: &Path, tool: &str) -> Option<PathBuf> {
    #[cfg(windows)]
    {
        for extension in ["exe", "cmd", "bat", "com"] {
            let candidate = dir.join(format!("{tool}.{extension}"));
            if is_executable(&candidate) {
                return Some(candidate);
            }
        }
    }
    let candidate = dir.join(tool);
    is_executable(&candidate).then_some(candidate)
}

/// Whether `path` is an executable file.
#[cfg(unix)]
fn is_executable(path: &Path) -> bool {
    use std::os::unix::fs::PermissionsExt as _;
    fs::metadata(path)
        .map(|metadata| metadata.is_file() && metadata.permissions().mode() & 0o111 != 0)
        .unwrap_or(false)
}

/// Whether `path` is an executable file.
#[cfg(not(unix))]
fn is_executable(path: &Path) -> bool {
    path.is_file()
}

/// The run lock file path, using `lock.rs`'s shared common-git-dir rule.
fn lock_path(root: &Path) -> PathBuf {
    crate::lock::lock_path(Some(root), root)
}

/// The repository's common git directory, for the shared gate cache.
fn git_common_dir(root: &Path) -> Option<PathBuf> {
    let output = git_output(root, &["rev-parse", "--git-common-dir"]).ok()?;
    if !output.status.success() {
        return None;
    }
    let path = PathBuf::from(String::from_utf8_lossy(&output.stdout).trim());
    Some(if path.is_absolute() {
        path
    } else {
        root.join(path)
    })
}

/// The raw reason inside an engine error, without its enum display prefix.
fn workflow_error_reason(error: &crate::Error) -> String {
    match error {
        crate::Error::Workflow(reason) => reason.clone(),
        crate::Error::Unsupported(reason) => (*reason).to_owned(),
        other => other.to_string(),
    }
}

/// Run one read-only git command without refreshing the index or taking
/// optional locks.
fn git_output(dir: &Path, args: &[&str]) -> Result<Output, String> {
    let mut command = Command::new("git");
    command
        .arg("--no-optional-locks")
        .arg("-C")
        .arg(dir)
        .args(args)
        .env("GIT_OPTIONAL_LOCKS", "0")
        .env("GIT_TERMINAL_PROMPT", "0")
        .stdin(Stdio::null());
    crate::process::hide_console(&mut command);
    command
        .output()
        .map_err(|error| format!("could not run git in {}: {error}", dir.display()))
}

/// The last non-empty stderr line of a failed git command.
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
    use crate::test_support::TempDir;

    const CLEAN_FLOW: &str = r#"
schema = 3
name = "probe"
revision = 2

[[step]]
id = "check"
kind = "gate"
command = "true"
timeout_secs = 30
"#;

    fn git(dir: &Path, args: &[&str]) {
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

    /// A committed repository with a flow, a pinned issue and no toolchain.
    fn fixture(dir: &TempDir, flow: &str, ignore_scratch: bool) -> (PathBuf, PathBuf) {
        let root = dir.path().join("repo");
        fs::create_dir(&root).expect("repository");
        git(&root, &["init", "--initial-branch=main", "--quiet"]);
        git(&root, &["config", "user.email", "engine@example.com"]);
        git(&root, &["config", "user.name", "Engine Probe"]);
        git(&root, &["config", "commit.gpgsign", "false"]);
        if ignore_scratch {
            fs::write(root.join(".gitignore"), ".scratch/\n").expect("gitignore");
        }
        let repo_flow = layout::workflow_file(&root);
        fs::create_dir_all(repo_flow.parent().expect("flow dir")).expect("flow dir");
        fs::write(&repo_flow, flow).expect("flow");
        let issue = root.join(".scratch/demo");
        fs::create_dir_all(issue.join("issues")).expect("issue folder");
        fs::write(layout::pinned_workflow(&issue), flow).expect("pin");
        fs::write(
            issue.join("spec.md"),
            "---\nstatus: ready-for-agent\n---\n\n# Probe run\n",
        )
        .expect("spec");
        git(&root, &["add", "-A"]);
        git(&root, &["commit", "--quiet", "-m", "issue"]);
        (root, issue.canonicalize().expect("canonical issue"))
    }

    fn codes(report: &DoctorReport) -> Vec<&'static str> {
        report.findings.iter().map(|finding| finding.code).collect()
    }

    fn finding<'a>(report: &'a DoctorReport, code: &str) -> &'a Diagnostic {
        report
            .findings
            .iter()
            .find(|finding| finding.code == code)
            .unwrap_or_else(|| panic!("expected `{code}` in {:?}", report.findings))
    }

    #[test]
    fn a_clean_checkout_on_main_has_no_blocking_finding() {
        let dir = TempDir::new();
        let (root, issue) = fixture(&dir, CLEAN_FLOW, false);
        let report = doctor(&issue);
        assert!(report.is_ok(), "{:?}", report.findings);
        assert_eq!(report.branch.as_deref(), Some("main"));
        assert!(!report.detached);
        assert_eq!(report.flow.as_deref(), Some("probe"));
        assert_eq!(report.flow_revision, Some(2));
        assert_eq!(report.flow_path, Some(layout::pinned_workflow(&issue)));
        assert_eq!(report.root, root);
        assert_eq!(report.issue.as_deref(), Some(issue.as_path()));
        assert!(
            codes(&report).contains(&"scratch-not-ignored"),
            "an unignored .scratch is the documented warning: {:?}",
            report.findings
        );
    }

    #[test]
    fn a_feature_branch_and_a_detached_head_are_blocking() {
        let dir = TempDir::new();
        let (root, issue) = fixture(&dir, CLEAN_FLOW, false);
        git(&root, &["checkout", "--quiet", "-b", "feature"]);
        let report = doctor(&issue);
        let branch = finding(&report, "branch-not-main");
        assert!(branch.severity.is_blocking());
        assert_eq!(branch.subject, "feature");
        assert!(branch.message.contains("`feature`"), "{}", branch.message);
        assert!(branch.fix.contains("checkout main"), "{}", branch.fix);
        assert_eq!(report.branch.as_deref(), Some("feature"));

        git(&root, &["checkout", "--quiet", "main"]);
        git(&root, &["checkout", "--quiet", "--detach", "HEAD"]);
        let report = doctor(&issue);
        let detached = finding(&report, "branch-not-main");
        assert!(detached.severity.is_blocking());
        assert!(
            detached.message.contains("detached HEAD"),
            "{}",
            detached.message
        );
        assert_eq!(report.branch, None);
        assert!(report.detached);
    }

    #[test]
    fn a_dirty_tree_outside_scratch_is_blocking_but_scratch_changes_are_not() {
        let dir = TempDir::new();
        let (_root, issue) = fixture(&dir, CLEAN_FLOW, false);
        fs::write(issue.join("scratch-only.md"), "inside the engine's area\n")
            .expect("scratch file");
        let clean = doctor(&issue);
        assert!(
            !codes(&clean).contains(&"dirty-tree"),
            "{:?}",
            clean.findings
        );

        let root = issue.parent().and_then(Path::parent).expect("repo root");
        fs::write(root.join("uncommitted.txt"), "oops\n").expect("dirty file");
        let report = doctor(&issue);
        let dirty = finding(&report, "dirty-tree");
        assert!(dirty.severity.is_blocking());
        assert_eq!(dirty.subject, "uncommitted.txt");
        assert!(
            dirty.fix.contains("stash") || dirty.fix.contains("commit"),
            "{}",
            dirty.fix
        );
        assert!(report.has_blocking());
    }

    #[test]
    fn both_scratch_ignore_states_report_their_consequence_and_fix() {
        let dir = TempDir::new();
        let (_root, ignored_issue) = fixture(&dir, CLEAN_FLOW, true);
        let report = doctor(&ignored_issue);
        let ignored = finding(&report, "scratch-ignored");
        assert_eq!(ignored.severity, Severity::Warning);
        assert!(ignored.message.contains("ignored"), "{}", ignored.message);
        assert!(
            ignored.fix.contains(".scratch"),
            "the ignored-state fix names the consequence: {}",
            ignored.fix
        );
        assert!(
            !codes(&report).contains(&"scratch-not-ignored"),
            "ignored .scratch must not also report the not-ignored warning: {:?}",
            report.findings
        );

        let dir = TempDir::new();
        let (_root, issue) = fixture(&dir, CLEAN_FLOW, false);
        let report = doctor(&issue);
        let warning = finding(&report, "scratch-not-ignored");
        assert_eq!(warning.severity, Severity::Info);
        assert!(
            warning.message.contains("not ignored"),
            "{}",
            warning.message
        );
        assert!(
            warning.message.contains("standard setup"),
            "the note names the protocol's normal setup: {}",
            warning.message
        );
        assert!(
            !report.has_blocking(),
            "the note never blocks: {:?}",
            report.findings
        );
    }

    #[test]
    fn an_enabled_replace_placeholder_is_blocking_and_suggests_the_detected_toolchain() {
        let dir = TempDir::new();
        let flow = r#"
schema = 3
name = "probe"
revision = 1

[[step]]
id = "test"
kind = "gate"
command = "REPLACE: the repository's test command"
timeout_secs = 30
"#;
        let (root, issue) = fixture(&dir, flow, false);
        fs::write(root.join("Cargo.toml"), "[package]\nname = \"probe\"\n").expect("manifest");
        git(&root, &["add", "Cargo.toml"]);
        git(&root, &["commit", "--quiet", "-m", "manifest"]);

        assert_eq!(
            suggested_gate_command(&root, "test").as_deref(),
            Some("cargo test --locked")
        );
        let suggestions = gate_suggestions(&root);
        assert_eq!(suggestions.len(), 1);
        assert_eq!(suggestions[0].ecosystem, "Rust / Cargo");

        let report = doctor(&issue);
        let placeholder = finding(&report, "replace-placeholder");
        assert!(placeholder.severity.is_blocking());
        assert_eq!(placeholder.subject, "test");
        assert!(
            placeholder.message.contains("REPLACE:"),
            "{}",
            placeholder.message
        );
        assert!(
            placeholder.fix.contains("cargo test --locked"),
            "the fix suggests a command from the probed toolchain: {}",
            placeholder.fix
        );
        assert!(
            placeholder.fix.contains("Rust / Cargo"),
            "the fix names the detected toolchain: {}",
            placeholder.fix
        );
    }

    #[test]
    fn a_live_run_lock_is_repo_busy_and_a_leftover_lock_file_is_a_warning() {
        let dir = TempDir::new();
        let (root, issue) = fixture(&dir, CLEAN_FLOW, false);
        let lock_folder = root.join(".git");
        let lock = crate::lock::RunLock::acquire(&lock_folder).expect("lock");
        let report = doctor(&issue);
        let busy = finding(&report, "repo-busy");
        assert!(busy.severity.is_blocking());
        assert!(
            busy.message.contains("another warp-flow process"),
            "{}",
            busy.message
        );
        assert!(!codes(&report).contains(&"stale-lock-file"));
        drop(lock);

        let report = doctor(&issue);
        assert!(
            !codes(&report).contains(&"repo-busy"),
            "{:?}",
            report.findings
        );
        let stale = finding(&report, "stale-lock-file");
        assert_eq!(stale.severity, Severity::Warning);
        assert!(
            stale.subject.ends_with(".warp-flow.lock"),
            "{}",
            stale.subject
        );
        assert!(stale.fix.contains("remove"), "{}", stale.fix);
    }

    #[test]
    fn a_linked_worktree_sees_the_run_lock_in_the_common_git_dir() {
        let dir = TempDir::new();
        let (root, _issue) = fixture(&dir, CLEAN_FLOW, false);
        let linked = dir.path().join("linked");
        git(
            &root,
            &[
                "worktree",
                "add",
                "--quiet",
                "-b",
                "linked",
                linked.to_str().expect("utf-8 linked path"),
            ],
        );
        let linked_issue = linked.join(".scratch/demo");
        let lock = crate::lock::RunLock::acquire(&root.join(".git")).expect("main lock");
        let report = doctor(&linked_issue);
        let busy = finding(&report, "repo-busy");
        assert!(busy.severity.is_blocking());
        assert_eq!(
            Path::new(&busy.subject)
                .parent()
                .expect("lock path parent")
                .canonicalize()
                .expect("common dir canonical"),
            root.join(".git")
                .canonicalize()
                .expect("main common dir canonical"),
            "doctor names the lock in the shared common git directory: {}",
            busy.subject
        );
        assert!(
            !linked.join(".scratch/.warp-flow.lock").exists(),
            "the worktree keeps no private lock file"
        );
        drop(lock);
    }

    #[test]
    fn stale_gate_cache_entries_are_warnings_with_a_fix() {
        let dir = TempDir::new();
        let (root, issue) = fixture(&dir, CLEAN_FLOW, false);
        let cache = root.join(".git/warp-flow-cache/gate-tree");
        fs::create_dir_all(&cache).expect("cache dir");
        fs::write(
            cache.join("task-01"),
            r#"{"revision": 1, "tree": "old-tree", "gates": []}"#,
        )
        .expect("proof");
        fs::write(cache.join("task-02.hit"), "leftover hit note\n").expect("hit");
        let report = doctor(&issue);
        let stale: Vec<&Diagnostic> = report
            .findings
            .iter()
            .filter(|finding| finding.code == "stale-gate-cache")
            .collect();
        assert_eq!(stale.len(), 2, "{:?}", report.findings);
        assert!(
            stale
                .iter()
                .any(|finding| finding.message.contains("task 01")
                    && finding.message.contains("revision 1")),
            "the proof names its stale revision: {stale:?}"
        );
        assert!(
            stale
                .iter()
                .all(|finding| finding.fix.contains("warp-flow-cache")),
            "{stale:?}"
        );
        assert!(
            report.is_ok(),
            "stale cache never blocks a start: {:?}",
            report.findings
        );
    }

    #[test]
    fn a_broken_repository_flow_still_collects_every_validation_finding() {
        let dir = TempDir::new();
        let (root, issue) = fixture(&dir, CLEAN_FLOW, false);
        let broken = r#"
schema = 3
name = "probe"
revision = 4

[[step]]
id = "test"
kind = "gate"
command = ""
depends_on = ["code"]

[[step]]
id = "code"
kind = "harness"
skill = "code"

[[step]]
id = "lint"
kind = "gate"
command = ""
depends_on = ["test"]
"#;
        fs::write(layout::workflow_file(&root), broken).expect("broken flow");
        fs::remove_file(layout::pinned_workflow(&issue)).expect("remove pin");
        git(&root, &["add", "-A"]);
        git(&root, &["commit", "--quiet", "-m", "broken flow"]);

        let report = doctor(&issue);
        assert_eq!(report.flow.as_deref(), Some("probe"));
        assert_eq!(report.flow_revision, Some(4));
        assert_eq!(
            report.flow_path,
            Some(
                layout::workflow_file(&root)
                    .canonicalize()
                    .expect("flow path")
            )
        );
        let missing: Vec<&str> = report
            .findings
            .iter()
            .filter(|finding| finding.code == "gate-no-command")
            .map(|finding| finding.subject.as_str())
            .collect();
        assert!(
            missing.contains(&"test") && missing.contains(&"lint"),
            "discovery's first refusal must not hide the other missing gate commands: {:?}",
            report.findings
        );
        assert!(report.has_blocking());
    }

    #[test]
    fn a_gate_tool_outside_path_is_blocking_with_the_env_fix() {
        let dir = TempDir::new();
        let flow = r#"
schema = 3
name = "probe"
revision = 1

[[step]]
id = "test"
kind = "gate"
command = "cargo test --locked"
timeout_secs = 30
"#;
        let (_root, issue) = fixture(&dir, flow, false);
        let home = dir.path().join("home");
        let cargo_dir = home.join(".cargo/bin");
        fs::create_dir_all(&cargo_dir).expect("cargo bin");
        let cargo = cargo_dir.join("cargo");
        fs::write(&cargo, "#!/bin/sh\nexit 0\n").expect("fake cargo");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            fs::set_permissions(&cargo, fs::Permissions::from_mode(0o755))
                .expect("executable cargo");
        }
        let environment = Environment {
            path: OsString::new(),
            home: Some(home.clone()),
        };
        let report = doctor_with_environment(&issue, None, &environment);
        let missing = finding(&report, "gate-path-missing");
        assert!(missing.severity.is_blocking());
        assert_eq!(missing.subject, "test");
        assert!(missing.message.contains("cargo"), "{}", missing.message);
        assert!(
            missing.message.contains("cargo/bin/cargo"),
            "the finding names where the tool actually is: {}",
            missing.message
        );
        assert!(
            missing.fix.contains("[env]") && missing.fix.contains("PATH"),
            "the fix points at the flow's env PATH: {}",
            missing.fix
        );

        // Adding that folder to the flow's own `[env] PATH` clears the gate
        // PATH finding, exactly as gates prepend that value.
        let fixed_flow = format!(
            "schema = 3\nname = \"probe\"\nrevision = 2\n\n[env]\nPATH = \"{}\"\n\n[[step]]\n\
             id = \"test\"\nkind = \"gate\"\ncommand = \"cargo test --locked\"\ntimeout_secs = 30\n",
            cargo_dir.display()
        );
        fs::write(layout::pinned_workflow(&issue), &fixed_flow).expect("pin");
        let fixed = doctor_with_environment(&issue, None, &environment);
        assert!(
            !codes(&fixed).contains(&"gate-path-missing"),
            "the flow's env PATH is honored: {:?}",
            fixed.findings
        );
    }

    #[test]
    fn a_missing_flow_is_reported_without_panicking() {
        let dir = TempDir::new();
        let root = dir.path().join("repo");
        fs::create_dir(&root).expect("repository");
        git(&root, &["init", "--initial-branch=main", "--quiet"]);
        git(&root, &["config", "user.email", "engine@example.com"]);
        git(&root, &["config", "user.name", "Engine Probe"]);
        fs::write(root.join("readme.md"), "x\n").expect("readme");
        git(&root, &["add", "-A"]);
        git(&root, &["commit", "--quiet", "-m", "init"]);
        let report = doctor(&root);
        let flow = finding(&report, "flow-missing");
        assert!(flow.severity.is_blocking());
        assert!(flow.fix.contains(".flow"), "{}", flow.fix);
        assert_eq!(report.flow, None);
    }

    #[test]
    fn a_path_outside_a_repository_reports_not_a_repository() {
        let dir = TempDir::new();
        let report = doctor(dir.path());
        let error = finding(&report, "not-a-repository");
        assert!(error.severity.is_blocking());
        assert!(
            error.message.contains("not a git repository"),
            "{}",
            error.message
        );
    }
}
