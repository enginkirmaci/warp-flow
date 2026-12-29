//! The shared read-only task loader for the Run record and Changes.
//!
//! One call, [`read_task`], reads everything a task panel needs and nothing
//! else: the task file's markdown body and path, its `**What to build:**`
//! intent, its branch's [`TaskDiff`] against the recorded base, the run's
//! conflict record (with any unmerged file), and the run's gates with the
//! last outcome recorded for each. The branch is the one the task file
//! records; this module never guesses one.
//!
//! The loader is read-only. It reads the issue folder and runs the core
//! module's read-only git queries ([`task_diff`]); it never writes a file,
//! checks out a branch, or commits. Panels call it on the background
//! executor and adopt the answer only while their [`ReadGeneration`] token is
//! still the newest, so a slow read for an old task cannot paint over the
//! selected one.
//!
//! [`patch_section`] and [`parse_patch_section`] are the per-file view of the
//! loaded patch: one file's slice and its numbered added/removed/context
//! lines.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use warp_flow_core::artifact::{Document, Issue};
use warp_flow_core::diff::{FileStatus, TaskDiff, task_diff};
use warp_flow_core::evidence::StepEvidence;
use warp_flow_core::graph::{Step, StepKind, Trigger, Workflow};
use warp_flow_core::worktree::Repo;

use crate::store::{self, StepState};
use crate::ui::changes_model::{
    AttemptCompare, AttemptRecord, AttemptSide, AttemptStep, Finding, FindingOrigin, ReviewDelta,
};

/// A token stamped on one background read. A screen adopts a result only while
/// its token is still the newest: starting the next read makes every older
/// token stale, so a late answer is dropped instead of painted.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct ReadToken(u64);

/// Monotonic tokens for background reads, shared by the task and document
/// readers. `Default` starts at no token; the first read is token 1.
#[derive(Default)]
pub(crate) struct ReadGeneration {
    current: u64,
}

impl ReadGeneration {
    /// Start a read and stamp it. Only this token is current until the next
    /// call.
    #[must_use = "a read's token decides whether its answer is still current"]
    pub(crate) fn begin(&mut self) -> ReadToken {
        self.current = self.current.wrapping_add(1);
        ReadToken(self.current)
    }

    /// Whether `token` belongs to the newest read.
    pub(crate) fn is_current(&self, token: ReadToken) -> bool {
        self.current == token.0
    }
}

/// One task's panel data, read from the folder and the repository.
pub(crate) struct TaskRead {
    /// The task file's markdown body, or the raw text when its front matter is
    /// malformed; `None` when the file is missing.
    pub(crate) body: Option<String>,
    /// The task file's path inside the issue folder (`issues/01-demo.md`).
    pub(crate) file: Option<String>,
    /// The task's `**What to build:**` paragraph, from the scanned run.
    pub(crate) intent: Option<String>,
    /// The branch's reading against the recorded base, including the
    /// `exists: false` state.
    pub(crate) diff: TaskDiff,
    /// The run's latest conflict record for this task, plus any unmerged file.
    pub(crate) conflicts: ConflictRead,
    /// The run's gates with this run's last outcome for each.
    pub(crate) gates: GateRead,
}

/// The run's conflict record for one task, as the repair file keeps it.
#[derive(Debug, Default, PartialEq, Eq)]
pub(crate) struct ConflictRead {
    /// The conflicting paths, sorted and unique.
    pub(crate) paths: Vec<String>,
    /// Why a record exists but names no file.
    pub(crate) note: Option<String>,
}

/// The run's gates plus what this run last did with each.
#[derive(Debug, Default)]
pub(crate) struct GateRead {
    pub(crate) gates: Vec<GateView>,
    /// Why there are no gates to draw, in one line.
    pub(crate) note: Option<String>,
}

/// One gate row: the run's gate and the run's last outcome for it.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct GateView {
    pub(crate) name: String,
    pub(crate) command: String,
    pub(crate) timeout_secs: u64,
    /// `Done` = the last run passed, `Failed` = it failed, `Idle` = not run.
    pub(crate) state: StepState,
    pub(crate) outcome: String,
}

/// One line of a single file's patch, with the line numbers both sides reach.
#[derive(Debug)]
pub(crate) struct PatchLine {
    pub(crate) kind: PatchKind,
    pub(crate) old_no: Option<usize>,
    pub(crate) new_no: Option<usize>,
    pub(crate) text: String,
}

/// Whether a patch line is context, added, or removed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PatchKind {
    Context,
    Added,
    Removed,
}

/// Read one task's file, branch diff, conflict record and the run's gates.
///
/// `issue` is the run's issue folder, `repo` its repository root, and `run`
/// the scanned record whose pinned workflow and log supply the gates. A task
/// not in the folder is an error; a task with no branch is the diff's
/// `exists: false` state, not an error.
pub(crate) fn read_task(
    repo: &Path,
    issue: &Path,
    number: u32,
    run: &store::Run,
) -> Result<TaskRead, String> {
    let opened = Issue::open(issue).map_err(|error| error.to_string())?;
    let task = opened
        .task(number)
        .ok_or_else(|| format!("task {number:02} is not in this issue folder"))?;
    let body = task_body(&task.path);
    let file = relative_to(issue, &task.path);
    let intent = run
        .task_rows
        .iter()
        .find(|row| row.number == number)
        .and_then(|row| row.intent.clone());
    let repo = Repo::open(repo).map_err(|error| error.to_string())?;
    let diff = task_diff(&repo, task).map_err(|error| error.to_string())?;
    let mut conflicts = read_conflicts(issue, number);
    for file in &diff.files {
        if file.status == FileStatus::Unmerged && !conflicts.paths.contains(&file.path) {
            conflicts.paths.push(file.path.clone());
        }
    }
    // A `resolved` task's work has landed, so no conflict can be current: not
    // the newest repair's, because the attempt that merged writes no repair of
    // its own to outrank the conflicted one, and not an unmerged file's, because
    // work already in the base branch leaves no merge in progress.
    if task.status.is_resolved() {
        conflicts = ConflictRead::default();
    }
    conflicts.paths.sort();
    conflicts.paths.dedup();
    let gates = read_gate_views(&repo.root, run);
    Ok(TaskRead {
        body,
        file,
        intent,
        diff,
        conflicts,
        gates,
    })
}

/// The part of a multi-file patch that belongs to `path`, header included.
pub(crate) fn patch_section(patch: &str, path: &str) -> Option<String> {
    let mut section = String::new();
    let mut inside = false;
    for line in patch.split_inclusive('\n') {
        if line.starts_with("diff --git ") {
            if inside {
                break;
            }
            inside = parse_diff_git_paths(line)
                .is_some_and(|(old_path, new_path)| new_path == path || old_path == path);
        }
        if inside {
            section.push_str(line);
        }
    }
    (!section.is_empty()).then_some(section)
}

/// Both repository-relative paths (`a/` and `b/` prefixes stripped) from one
/// `diff --git ` header line, with optional double quotes and C-style escapes.
fn parse_diff_git_paths(line: &str) -> Option<(String, String)> {
    let rest = line
        .strip_prefix("diff --git ")?
        .trim_end_matches(['\r', '\n']);
    if rest.starts_with('"') {
        let (a_raw, a_used) = parse_quoted_token(rest)?;
        let after_a = rest[a_used..].trim_start_matches([' ', '\t']);
        return Some((
            a_raw.strip_prefix("a/")?.to_owned(),
            parse_trailing_b_path(after_a)?,
        ));
    }
    // Unquoted first token: split on the last ` b/` separator so spaces in a
    // path do not split it early, falling back to the first space for a
    // mixed header where only the second path is quoted.
    let (a_raw, b_part) = match rest.rfind(" b/") {
        Some(sep) => (&rest[..sep], &rest[sep + 1..]),
        None => rest.split_once(' ')?,
    };
    Some((
        a_raw.strip_prefix("a/")?.to_owned(),
        parse_trailing_b_path(b_part)?,
    ))
}

/// The `b/...` path at the end of a `diff --git ` header: quoted, or the whole
/// remaining text (an unquoted `b/` path may itself contain spaces).
fn parse_trailing_b_path(b_part: &str) -> Option<String> {
    if b_part.starts_with('"') {
        let (raw, used) = parse_quoted_token(b_part)?;
        if !b_part[used..].trim().is_empty() {
            return None;
        }
        raw.strip_prefix("b/").map(str::to_owned)
    } else {
        b_part.strip_prefix("b/").map(str::to_owned)
    }
}

/// A double-quoted token at the start of `input`, unescaping `\"`, `\\` and
/// git's octal byte escapes (`\ooo`, which encode UTF-8 bytes).
fn parse_quoted_token(input: &str) -> Option<(String, usize)> {
    if !input.starts_with('"') {
        return None;
    }
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(input.len());
    let mut i = 1;
    while i < bytes.len() {
        match bytes[i] {
            b'"' => return Some((String::from_utf8(out).ok()?, i + 1)),
            b'\\' => {
                i += 1;
                match bytes.get(i).copied()? {
                    b'"' => {
                        out.push(b'"');
                        i += 1;
                    }
                    b'\\' => {
                        out.push(b'\\');
                        i += 1;
                    }
                    b'n' => {
                        out.push(b'\n');
                        i += 1;
                    }
                    b't' => {
                        out.push(b'\t');
                        i += 1;
                    }
                    b'r' => {
                        out.push(b'\r');
                        i += 1;
                    }
                    first @ b'0'..=b'7' => {
                        let mut value = u32::from(first - b'0');
                        i += 1;
                        for _ in 0..2 {
                            let Some(next @ b'0'..=b'7') = bytes.get(i).copied() else {
                                break;
                            };
                            value = value * 8 + u32::from(next - b'0');
                            i += 1;
                        }
                        out.push(u8::try_from(value).ok()?);
                    }
                    _ => return None,
                }
            }
            byte => {
                out.push(byte);
                i += 1;
            }
        }
    }
    None
}

/// Parse one file's unified patch into numbered lines, so a conflict block can
/// draw each side in the gutter widths the design asks for.
pub(crate) fn parse_patch_section(section: &str) -> Vec<PatchLine> {
    let mut lines = Vec::new();
    let mut old = 0usize;
    let mut new = 0usize;
    for line in section.lines() {
        if line.starts_with("@@") {
            if let Some((old_start, new_start)) = hunk_numbers(line) {
                old = old_start;
                new = new_start;
            }
            continue;
        }
        if line.starts_with("diff --git")
            || line.starts_with("index ")
            || line.starts_with("--- ")
            || line.starts_with("+++ ")
            || line.starts_with("new file mode")
            || line.starts_with("deleted file mode")
            || line.starts_with("old mode")
            || line.starts_with("new mode")
            || line.starts_with("similarity index")
            || line.starts_with("dissimilarity index")
            || line.starts_with("rename from")
            || line.starts_with("rename to")
            || line.starts_with("\\ No newline")
        {
            continue;
        }
        if let Some(text) = line.strip_prefix('+') {
            lines.push(PatchLine {
                kind: PatchKind::Added,
                old_no: None,
                new_no: Some(new),
                text: text.to_owned(),
            });
            new += 1;
        } else if let Some(text) = line.strip_prefix('-') {
            lines.push(PatchLine {
                kind: PatchKind::Removed,
                old_no: Some(old),
                new_no: None,
                text: text.to_owned(),
            });
            old += 1;
        } else if let Some(text) = line.strip_prefix(' ') {
            lines.push(PatchLine {
                kind: PatchKind::Context,
                old_no: Some(old),
                new_no: Some(new),
                text: text.to_owned(),
            });
            old += 1;
            new += 1;
        }
    }
    lines
}

/// The `-a,b +c,d` numbers of a `@@` header.
fn hunk_numbers(line: &str) -> Option<(usize, usize)> {
    let rest = &line[line.find('-')? + 1..];
    let mut parts = rest.split(' ');
    let old = parts.next()?.split(',').next()?.parse().ok()?;
    let new = parts
        .next()?
        .trim_start_matches('+')
        .split(',')
        .next()?
        .parse()
        .ok()?;
    Some((old, new))
}

/// `path` as the issue folder sees it: `issues/01-demo.md`, when it sits under
/// the folder at all.
fn relative_to(issue: &Path, path: &Path) -> Option<String> {
    path.strip_prefix(issue)
        .ok()
        .map(|relative| relative.to_string_lossy().replace('\\', "/"))
}

/// The task file's markdown body, or the raw text when its front matter is
/// malformed; a missing file is simply no body.
fn task_body(path: &Path) -> Option<String> {
    match Document::read(path) {
        Ok(document) => Some(document.body),
        Err(_) => fs::read_to_string(path).ok(),
    }
}

/// The run's conflict record for `task`: the newest `repairs/NN.md` that names
/// it, when the engine recorded a conflict there. A later repair for the task
/// means the conflict was retried and is no longer the run's state. A `resolved`
/// task outranks the whole record — see `read_task`, because the merge that
/// lands the work writes no repair.
fn read_conflicts(issue: &Path, task: u32) -> ConflictRead {
    let dir = issue.join("repairs");
    let Ok(entries) = fs::read_dir(&dir) else {
        return ConflictRead::default();
    };
    let mut paths: Vec<PathBuf> = entries
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| path.extension().and_then(|ext| ext.to_str()) == Some("md"))
        .collect();
    paths.sort();
    paths.reverse();
    for path in paths {
        let Ok(document) = Document::read(&path) else {
            continue;
        };
        if let Some(recorded) = document.front.get("task") {
            let Ok(recorded) = recorded.trim().parse::<u32>() else {
                continue;
            };
            if recorded != task {
                continue;
            }
        }
        let conflicted = document
            .front
            .get("outcome")
            .is_some_and(|outcome| outcome.trim() == "conflicted");
        if !conflicted {
            return ConflictRead::default();
        }
        let paths = conflict_paths(&document.body);
        return ConflictRead {
            note: paths
                .is_empty()
                .then(|| "the engine recorded a conflict without naming the file".to_owned()),
            paths,
        };
    }
    ConflictRead::default()
}

/// The `~~~` block a repair's body carries: the conflicting paths, one per
/// line.
fn conflict_paths(body: &str) -> Vec<String> {
    let mut inside = false;
    let mut paths = Vec::new();
    for line in body.lines() {
        let trimmed = line.trim();
        if trimmed == "~~~" {
            inside = !inside;
            continue;
        }
        if inside && !trimmed.is_empty() {
            paths.push(trimmed.trim_start_matches("./").to_owned());
        }
    }
    paths.sort();
    paths.dedup();
    paths
}

/// The run's gate steps joined with this run's last outcome for each.
///
/// A gate is a step (ADR-0015), so the card reads the same graph the run does
/// rather than a second file that could disagree with it: the run's pinned
/// copy when it has one, the repository template only for a run that was
/// started without a pinned copy. Editing `.flow/workflow.toml` after a run
/// starts must not change that run's gate rows.
fn read_gate_views(repo: &Path, run: &store::Run) -> GateRead {
    let pinned = warp_flow_core::layout::pinned_workflow(&run.dir);
    let path = if pinned.is_file() {
        pinned
    } else {
        run.workflow_path
            .clone()
            .unwrap_or_else(|| warp_flow_core::layout::workflow_file(repo))
    };
    let workflow = match run.graph.as_ref() {
        Some(workflow) => workflow.clone(),
        None => match warp_flow_core::graph::Workflow::read(&path) {
            Ok(workflow) => workflow,
            Err(error) => {
                return GateRead {
                    gates: Vec::new(),
                    note: Some(format!("{}", error)),
                };
            }
        },
    };
    let gates: Vec<GateView> = workflow
        .steps
        .iter()
        .filter(|step| step.kind == StepKind::Gate)
        .map(|step| {
            let (state, outcome) = gate_outcome(run, &step.id);
            GateView {
                name: step.id.clone(),
                command: step.command.clone().unwrap_or_default(),
                timeout_secs: step.timeout_secs.unwrap_or(900),
                state,
                outcome,
            }
        })
        .collect();
    if gates.is_empty() {
        GateRead {
            gates,
            note: Some("No gate steps in .flow/workflow.toml yet.".to_owned()),
        }
    } else {
        GateRead { gates, note: None }
    }
}

/// What the run last did with `gate`: the newest log row of a step that names
/// it, classified the way the run screen classifies outcomes.
fn gate_outcome(run: &store::Run, gate: &str) -> (StepState, String) {
    let mut latest: Option<&store::RunRow> = None;
    for step in &run.steps {
        if step.kind != Some(StepKind::Gate) || step.id != gate {
            continue;
        }
        for row in &run.rows {
            if row.step == step.id {
                latest = Some(row);
            }
        }
    }
    match latest {
        Some(row) => (store::outcome_state(&row.outcome), row.outcome.clone()),
        None => (StepState::Idle, "not run yet".to_owned()),
    }
}

/// The review desk's read-only reading for one selected task: the delta since
/// the last archived review, the findings rail and each per-task step's
/// attempt evidence.
pub(crate) struct ReviewDeskRead {
    pub(crate) delta: ReviewDelta,
    pub(crate) findings: Vec<Finding>,
    pub(crate) attempts: BTreeMap<String, AttemptCompare>,
    pub(crate) attempt_steps: Vec<AttemptStep>,
}

/// Read the review delta, findings rail and attempt comparisons for `task`.
///
/// Everything is read from the issue folder and read-only git queries; no file
/// is written and no session starts. The review delta comes from the newest
/// `attempts/<review artifact>-a<round>.md` (the same archive the engine's
/// review prompt reads) and counts commits only after proving the recorded
/// `HEAD:` is an ancestor of the task's recorded branch. Findings come from
/// `findings/NN.md` and review artifacts; attempt comparison reads archived
/// step evidence under `attempts/` with a canonical `steps/` fallback.
pub(crate) fn read_review_desk(
    repo: &Path,
    issue: &Path,
    task: u32,
    run: &store::Run,
) -> ReviewDeskRead {
    let workflow = pinned_graph(issue, run);
    let delta = match &workflow {
        Ok(workflow) => read_review_delta(repo, issue, task, run, workflow),
        Err(reason) => ReviewDelta::NoWorkflow {
            reason: reason.clone(),
        },
    };
    let findings = match &workflow {
        Ok(workflow) => read_findings(issue, task, run, workflow),
        Err(_) => read_engine_findings(issue),
    };
    let (attempts, attempt_steps) = match &workflow {
        Ok(workflow) => read_attempt_compares(issue, task, workflow),
        Err(_) => (BTreeMap::new(), Vec::new()),
    };
    ReviewDeskRead {
        delta,
        findings,
        attempts,
        attempt_steps,
    }
}

fn pinned_graph(issue: &Path, run: &store::Run) -> Result<Workflow, String> {
    if let Some(graph) = &run.graph {
        return Ok(graph.clone());
    }
    let path = {
        let pinned = warp_flow_core::layout::pinned_workflow(issue);
        if pinned.is_file() {
            pinned
        } else if let Some(path) = &run.workflow_path {
            path.clone()
        } else {
            return Err("there is no pinned flow for this run".to_owned());
        }
    };
    Workflow::read(&path).map_err(|error| error.to_string())
}

/// The enabled per-task harness steps that count as review steps: a step
/// named or skilled `review`, or any per-task harness step declaring a
/// `verdict_changes` edge.
fn review_steps(workflow: &Workflow) -> Vec<&Step> {
    workflow
        .steps
        .iter()
        .filter(|step| {
            step.enabled
                && step.per_task
                && step.kind == StepKind::Harness
                && (step.id == "review"
                    || step.skill.as_deref() == Some("review")
                    || step
                        .edges
                        .iter()
                        .any(|edge| edge.when == Trigger::VerdictChanges))
        })
        .collect()
}

/// The artifact a review step writes for `task`, using the engine's own
/// naming: `review.md` becomes `review-01.md` for a per-task step.
fn review_artifact(step: &Step, task: u32) -> Option<String> {
    let produces = step.produces.as_deref()?;
    if step.per_task {
        Some(with_task_number(produces, task))
    } else {
        Some(produces.to_owned())
    }
}

/// `review.md` → `review-01.md`, keeping any folder the path names.
fn with_task_number(produces: &str, number: u32) -> String {
    let path = Path::new(produces);
    let Some(stem) = path.file_stem().and_then(|stem| stem.to_str()) else {
        return produces.to_owned();
    };
    let named = match path.extension().and_then(|extension| extension.to_str()) {
        Some(extension) => format!("{stem}-{number:02}.{extension}"),
        None => format!("{stem}-{number:02}"),
    };
    match path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
    {
        Some(parent) => parent.join(named).to_string_lossy().into_owned(),
        None => named,
    }
}

/// The round-numbered copies under `attempts/` for one artifact, low to high.
fn archive_entries(issue: &Path, artifact: &str) -> Vec<(u32, PathBuf)> {
    let artifact = Path::new(artifact);
    let Some(stem) = artifact.file_stem().and_then(|stem| stem.to_str()) else {
        return Vec::new();
    };
    let prefix = format!("{stem}-a");
    let suffix = artifact
        .extension()
        .and_then(|extension| extension.to_str())
        .map(|extension| format!(".{extension}"))
        .unwrap_or_default();
    let dir = match artifact
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
    {
        Some(parent) => issue.join("attempts").join(parent),
        None => issue.join("attempts"),
    };
    let Ok(entries) = fs::read_dir(&dir) else {
        return Vec::new();
    };
    let mut rounds: Vec<(u32, PathBuf)> = entries
        .flatten()
        .filter_map(|entry| {
            let path = entry.path();
            let name = entry.file_name();
            let name = name.to_string_lossy();
            let rest = name.strip_prefix(&prefix)?;
            let number = rest.strip_suffix(&suffix)?;
            if number.is_empty() || !number.chars().all(|ch| ch.is_ascii_digit()) {
                return None;
            }
            number.parse::<u32>().ok().map(|round| (round, path))
        })
        .collect();
    rounds.sort_by_key(|(round, _)| *round);
    rounds
}

/// The `HEAD:` line of a review artifact body, exactly as the engine's review
/// prompt reads it.
fn head_line(body: &str) -> Option<String> {
    body.lines().find_map(|line| {
        line.trim()
            .strip_prefix("HEAD:")
            .map(|rest| rest.trim().trim_matches('`').trim().to_owned())
            .filter(|head| !head.is_empty())
    })
}

fn relative_path(issue: &Path, path: &Path) -> String {
    path.strip_prefix(issue)
        .map(|relative| relative.to_string_lossy().replace('\\', "/"))
        .unwrap_or_else(|_| path.to_string_lossy().replace('\\', "/"))
}

fn git_output(repo: &Path, args: &[&str]) -> std::result::Result<std::process::Output, String> {
    let mut command = Command::new("git");
    command
        .args(args)
        .current_dir(repo)
        .env("GIT_TERMINAL_PROMPT", "0");
    warpui_kit_platform::process::hide_console(&mut command);
    command
        .output()
        .map_err(|error| format!("git could not start: {error}"))
}

/// Resolve `rev` to a full commit id, if it names a commit in this repository.
fn git_commit(repo: &Path, rev: &str) -> Option<String> {
    if rev.is_empty() || rev.starts_with('-') || rev.chars().any(char::is_whitespace) {
        return None;
    }
    let expression = format!("{rev}^{{commit}}");
    let output = git_output(
        repo,
        &[
            "rev-parse",
            "--verify",
            "--quiet",
            "--end-of-options",
            &expression,
        ],
    )
    .ok()?;
    if !output.status.success() {
        return None;
    }
    let commit = String::from_utf8_lossy(&output.stdout).trim().to_owned();
    (!commit.is_empty()).then_some(commit)
}

fn read_review_delta(
    repo: &Path,
    issue: &Path,
    task: u32,
    run: &store::Run,
    workflow: &Workflow,
) -> ReviewDelta {
    let steps = review_steps(workflow);
    if steps.is_empty() {
        return ReviewDelta::NoReviewStep;
    }
    // Prefer a review step that actually has an archived round; otherwise the
    // first step with an artifact explains the empty archive honestly, and a
    // step without any artifact explains that instead.
    let step = steps
        .iter()
        .find(|step| {
            review_artifact(step, task)
                .is_some_and(|artifact| !archive_entries(issue, &artifact).is_empty())
        })
        .copied()
        .or_else(|| {
            steps
                .iter()
                .find(|step| review_artifact(step, task).is_some())
                .copied()
        })
        .unwrap_or(steps[0]);
    let Some(artifact) = review_artifact(step, task) else {
        return ReviewDelta::NoArtifact {
            step: step.id.clone(),
        };
    };
    let archives = archive_entries(issue, &artifact);
    let Some((round, archive_path)) = archives.last() else {
        return ReviewDelta::NoArchive {
            step: step.id.clone(),
        };
    };
    let archive = relative_path(issue, archive_path);
    let document = match Document::read(archive_path) {
        Ok(document) => document,
        Err(error) => {
            return ReviewDelta::Unreadable {
                step: step.id.clone(),
                round: *round,
                archive,
                reason: error.to_string(),
            };
        }
    };
    let Some(head) = head_line(&document.body) else {
        return ReviewDelta::MissingHead {
            step: step.id.clone(),
            round: *round,
            archive,
        };
    };
    let branch = run
        .task_rows
        .iter()
        .find(|row| row.number == task)
        .and_then(|row| row.branch.clone());
    let Some(branch) = branch else {
        return ReviewDelta::NoBranch {
            step: step.id.clone(),
            round: *round,
            archive,
            head,
        };
    };
    let Some(head_commit) = git_commit(repo, &head) else {
        return ReviewDelta::MissingCommit {
            step: step.id.clone(),
            round: *round,
            archive,
            head,
        };
    };
    let Some(tip) = git_commit(repo, &format!("refs/heads/{branch}")) else {
        return ReviewDelta::BranchGone {
            step: step.id.clone(),
            round: *round,
            archive,
            head,
            branch,
        };
    };
    let ancestor = git_output(repo, &["merge-base", "--is-ancestor", &head_commit, &tip]);
    match ancestor {
        Ok(output) if output.status.success() => {}
        Ok(output) if output.status.code() == Some(1) => {
            return ReviewDelta::NotAncestor {
                step: step.id.clone(),
                round: *round,
                archive,
                head,
                branch,
            };
        }
        Ok(output) => {
            return ReviewDelta::CannotCount {
                step: step.id.clone(),
                round: *round,
                archive,
                head,
                branch,
                reason: format!(
                    "git merge-base exited {}",
                    output
                        .status
                        .code()
                        .map_or_else(|| "without a code".to_owned(), |code| code.to_string())
                ),
            };
        }
        Err(reason) => {
            return ReviewDelta::CannotCount {
                step: step.id.clone(),
                round: *round,
                archive,
                head,
                branch,
                reason,
            };
        }
    }
    let range = format!("{head_commit}..{tip}");
    match git_output(repo, &["rev-list", "--count", &range]) {
        Ok(output) if output.status.success() => {
            let count = String::from_utf8_lossy(&output.stdout)
                .trim()
                .parse::<usize>()
                .ok();
            match count {
                Some(commits) => ReviewDelta::CommitsSince {
                    step: step.id.clone(),
                    round: *round,
                    archive,
                    head,
                    branch,
                    commits,
                },
                None => ReviewDelta::CannotCount {
                    step: step.id.clone(),
                    round: *round,
                    archive,
                    head,
                    branch,
                    reason: "git rev-list did not return a number".to_owned(),
                },
            }
        }
        Ok(output) => ReviewDelta::CannotCount {
            step: step.id.clone(),
            round: *round,
            archive,
            head,
            branch,
            reason: format!(
                "git rev-list exited {}",
                output
                    .status
                    .code()
                    .map_or_else(|| "without a code".to_owned(), |code| code.to_string())
            ),
        },
        Err(reason) => ReviewDelta::CannotCount {
            step: step.id.clone(),
            round: *round,
            archive,
            head,
            branch,
            reason,
        },
    }
}

fn read_findings(issue: &Path, task: u32, run: &store::Run, workflow: &Workflow) -> Vec<Finding> {
    let mut findings = read_engine_findings(issue);
    for step in review_steps(workflow) {
        let Some(artifact) = review_artifact(step, task) else {
            continue;
        };
        let archives = archive_entries(issue, &artifact);
        let latest = archives.last().and_then(|(_, path)| fs::read(path).ok());
        for (round, path) in &archives {
            let relative = relative_path(issue, path);
            let id = format!(
                "review-{}-a{round}",
                Path::new(&artifact)
                    .file_stem()
                    .and_then(|stem| stem.to_str())
                    .unwrap_or("review")
            );
            findings.extend(read_artifact_findings(
                path,
                &relative,
                step,
                task,
                Some(*round),
                &id,
            ));
        }
        let canonical = issue.join(&artifact);
        if canonical.is_file() {
            let bytes = fs::read(&canonical).ok();
            if latest.is_some() && bytes == latest {
                continue;
            }
            let round = archives
                .last()
                .map(|(round, _)| *round)
                .or_else(|| review_round_hint(run, &step.id, task));
            let relative = relative_path(issue, &canonical);
            let id = format!(
                "review-{}",
                Path::new(&artifact)
                    .file_stem()
                    .and_then(|stem| stem.to_str())
                    .unwrap_or("review")
            );
            findings.extend(read_artifact_findings(
                &canonical, &relative, step, task, round, &id,
            ));
        }
    }
    findings
}

fn review_round_hint(run: &store::Run, step: &str, task: u32) -> Option<u32> {
    let count = run
        .rows
        .iter()
        .filter(|row| row.step == step && row.task.trim().parse::<u32>().ok() == Some(task))
        .count();
    u32::try_from(count).ok().filter(|count| *count > 0)
}

fn read_engine_findings(issue: &Path) -> Vec<Finding> {
    let dir = issue.join("findings");
    let Ok(entries) = fs::read_dir(&dir) else {
        return Vec::new();
    };
    let mut paths: Vec<PathBuf> = entries
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| path.extension().and_then(|ext| ext.to_str()) == Some("md"))
        .collect();
    paths.sort();
    let mut findings = Vec::new();
    for path in paths {
        let Ok(document) = Document::read(&path) else {
            continue;
        };
        let front = &document.front;
        let note = finding_note(&document.body);
        let mut file = front
            .get("file")
            .or_else(|| front.get("path"))
            .map(|value| value.trim().trim_start_matches("./"))
            .filter(|value| !value.is_empty())
            .map(str::to_owned);
        let mut line = front
            .get("line")
            .and_then(|value| value.trim().parse::<u32>().ok());
        if file.is_none()
            && let Some((parsed_file, parsed_line)) = parse_file_line(&note)
        {
            file = Some(parsed_file);
            line = line.or(parsed_line);
        }
        let stem = path
            .file_stem()
            .and_then(|stem| stem.to_str())
            .unwrap_or("finding");
        findings.push(Finding {
            id: format!("finding-{stem}"),
            origin: FindingOrigin::EngineRecorded {
                file: relative_path(issue, &path),
            },
            step: front
                .get("step")
                .map(str::trim)
                .filter(|value| !value.is_empty())
                .map(str::to_owned),
            task: front
                .get("task")
                .and_then(|value| value.trim().parse::<u32>().ok()),
            round: front
                .get("round")
                .and_then(|value| value.trim().parse::<u32>().ok()),
            budget: front
                .get("budget")
                .and_then(|value| value.trim().parse::<u32>().ok()),
            edge: front
                .get("edge")
                .map(str::trim)
                .filter(|value| !value.is_empty())
                .map(str::to_owned),
            source: front
                .get("source")
                .map(str::trim)
                .filter(|value| !value.is_empty())
                .map(str::to_owned),
            at: front
                .get("at")
                .map(str::trim)
                .filter(|value| !value.is_empty())
                .map(str::to_owned),
            file,
            line,
            note,
            disposition: front
                .get("disposition")
                .map(str::trim)
                .filter(|value| !value.is_empty())
                .map(str::to_owned),
        });
    }
    findings
}

/// The person's note from an engine-recorded finding body; the body itself
/// when it does not carry the engine's preamble.
fn finding_note(body: &str) -> String {
    let trimmed = body.trim();
    if let Some((_, note)) = trimmed.split_once("and wrote:") {
        note.trim().to_owned()
    } else {
        trimmed.to_owned()
    }
}

fn read_artifact_findings(
    path: &Path,
    relative: &str,
    step: &Step,
    task: u32,
    round: Option<u32>,
    id_base: &str,
) -> Vec<Finding> {
    let Ok(document) = Document::read(path) else {
        return Vec::new();
    };
    let verdict = document
        .front
        .get("verdict")
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_owned);
    review_body_items(&document.body)
        .into_iter()
        .enumerate()
        .map(|(index, note)| {
            let (file, line) = match parse_file_line(&note) {
                Some((file, line)) => (Some(file), line),
                None => (None, None),
            };
            Finding {
                id: format!("{id_base}-{}", index + 1),
                origin: FindingOrigin::ReviewArtifact {
                    artifact: relative.to_owned(),
                    verdict: verdict.clone(),
                },
                step: Some(step.id.clone()),
                task: Some(task),
                round,
                budget: None,
                edge: None,
                source: None,
                at: None,
                file,
                line,
                note,
                disposition: None,
            }
        })
        .collect()
}

/// The body lines of a review artifact that read as findings: list items when
/// the body has any, else each paragraph after the heading and metadata.
fn review_body_items(body: &str) -> Vec<String> {
    let lines: Vec<&str> = body.lines().collect();
    let mut items = Vec::new();
    let mut has_list = false;
    for line in &lines {
        let trimmed = line.trim();
        if trimmed.is_empty()
            || trimmed.starts_with('#')
            || trimmed.starts_with("Branch:")
            || trimmed.starts_with("HEAD:")
        {
            continue;
        }
        if let Some(item) = list_item_text(trimmed) {
            has_list = true;
            items.push(item.to_owned());
        }
    }
    if has_list {
        return items;
    }
    let mut paragraph = String::new();
    for line in lines {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            if !paragraph.is_empty() {
                items.push(std::mem::take(&mut paragraph));
            }
            continue;
        }
        if trimmed.starts_with('#')
            || trimmed.starts_with("Branch:")
            || trimmed.starts_with("HEAD:")
        {
            if !paragraph.is_empty() {
                items.push(std::mem::take(&mut paragraph));
            }
            continue;
        }
        if !paragraph.is_empty() {
            paragraph.push(' ');
        }
        paragraph.push_str(trimmed);
    }
    if !paragraph.is_empty() {
        items.push(paragraph);
    }
    items
}

fn list_item_text(line: &str) -> Option<&str> {
    for marker in ["- ", "* ", "+ "] {
        if let Some(rest) = line.strip_prefix(marker) {
            let rest = rest.trim();
            return (!rest.is_empty()).then_some(rest);
        }
    }
    let digits = line.chars().take_while(char::is_ascii_digit).count();
    if digits > 0 {
        let rest = &line[digits..];
        for marker in [". ", ") "] {
            if let Some(rest) = rest.strip_prefix(marker) {
                let rest = rest.trim();
                return (!rest.is_empty()).then_some(rest);
            }
        }
    }
    None
}

/// The first `path:line` (or `path`) reference in text, if one is present.
fn parse_file_line(text: &str) -> Option<(String, Option<u32>)> {
    for raw in text.split_whitespace() {
        let token = raw.trim_matches(|ch: char| {
            matches!(
                ch,
                '`' | '"' | '\'' | '*' | '_' | '(' | ')' | '[' | ']' | '{' | '}' | ',' | ';' | '.'
            )
        });
        let Some((file, line_text)) = token.rsplit_once(':') else {
            continue;
        };
        if file.is_empty()
            || !(file.contains('/') || file.contains('\\') || file.contains('.'))
            || file.contains("://")
            || file.starts_with('-')
        {
            continue;
        }
        let line = if line_text.chars().all(|ch| ch.is_ascii_digit()) && !line_text.is_empty() {
            line_text.parse::<u32>().ok()
        } else {
            None
        };
        let file = file.trim_start_matches("./");
        return Some((file.to_owned(), line));
    }
    None
}

fn read_attempt_compares(
    issue: &Path,
    task: u32,
    workflow: &Workflow,
) -> (BTreeMap<String, AttemptCompare>, Vec<AttemptStep>) {
    let mut compares = BTreeMap::new();
    let mut steps_out = Vec::new();
    for step in workflow
        .steps
        .iter()
        .filter(|step| step.enabled && step.per_task)
    {
        let archives = step_archives(issue, &step.id, task);
        let canonical_path = StepEvidence::path(issue, &step.id, Some(task));
        let canonical = if canonical_path.is_file() {
            read_attempt_record(issue, &canonical_path, step, task, true, None).ok()
        } else {
            None
        };
        let mut archive_sides: Vec<Result<AttemptRecord, String>> = archives
            .iter()
            .map(|(round, path)| read_attempt_record(issue, path, step, task, false, Some(*round)))
            .collect();
        let earlier_missing = || AttemptSide::Missing {
            reason: format!(
                "No earlier attempt archive for `{}` task {task:02} under `attempts/`.",
                step.id
            ),
        };
        let (previous, current) = if archive_sides.is_empty() {
            let current = match canonical {
                Some(record) => AttemptSide::Record(record),
                None => AttemptSide::Missing {
                    reason: format!(
                        "No attempt archive or step record for `{}` task {task:02} yet.",
                        step.id
                    ),
                },
            };
            (earlier_missing(), current)
        } else {
            let latest = archive_sides
                .pop()
                .expect("the non-empty archive list has a latest record");
            let latest_side = match &latest {
                Ok(record) => AttemptSide::Record(record.clone()),
                Err(reason) => AttemptSide::Missing {
                    reason: reason.clone(),
                },
            };
            let previous = match archive_sides.last() {
                Some(Ok(record)) => AttemptSide::Record(record.clone()),
                Some(Err(reason)) => AttemptSide::Missing {
                    reason: reason.clone(),
                },
                None => earlier_missing(),
            };
            if let Some(canonical_record) = canonical
                && let Ok(latest_record) = &latest
                && canonical_record.round.unwrap_or(0) > latest_record.round.unwrap_or(0)
            {
                (
                    AttemptSide::Record(latest_record.clone()),
                    AttemptSide::Record(canonical_record),
                )
            } else {
                (previous, latest_side)
            }
        };
        let has_record = !archives.is_empty() || canonical_path.is_file();
        steps_out.push(AttemptStep {
            id: step.id.clone(),
            archives: archives.len(),
            has_record,
        });
        compares.insert(
            step.id.clone(),
            AttemptCompare {
                step: step.id.clone(),
                task,
                previous,
                current,
            },
        );
    }
    (compares, steps_out)
}

/// The archive copies for a per-task step and task, low to high.
fn step_archives(issue: &Path, step: &str, task: u32) -> Vec<(u32, PathBuf)> {
    let dir = issue.join("attempts");
    let Ok(entries) = fs::read_dir(&dir) else {
        return Vec::new();
    };
    let prefix = format!("{step}-task-{task:02}-a");
    let mut archives: Vec<(u32, PathBuf)> = entries
        .flatten()
        .filter_map(|entry| {
            let name = entry.file_name();
            let name = name.to_string_lossy();
            let rest = name.strip_prefix(&prefix)?;
            let number = rest.strip_suffix(".md")?;
            if number.is_empty() || !number.chars().all(|ch| ch.is_ascii_digit()) {
                return None;
            }
            number
                .parse::<u32>()
                .ok()
                .map(|round| (round, entry.path()))
        })
        .collect();
    archives.sort_by_key(|(round, _)| *round);
    archives
}

fn read_attempt_record(
    issue: &Path,
    path: &Path,
    step: &Step,
    task: u32,
    canonical: bool,
    round_hint: Option<u32>,
) -> std::result::Result<AttemptRecord, String> {
    let evidence = StepEvidence::read(path).map_err(|error| {
        format!(
            "`{}` could not be read as step evidence: {error}",
            relative_path(issue, path)
        )
    })?;
    Ok(AttemptRecord {
        step: step.id.clone(),
        task,
        source: relative_path(issue, path),
        canonical,
        round: evidence.round.or(round_hint),
        attempt: evidence.attempt,
        outcome: evidence.outcome,
        started: evidence.started,
        finished: evidence.finished,
        duration_ms: evidence.duration_ms,
        command: evidence.command,
        exit_code: evidence.exit_code,
        output: evidence.output,
    })
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::{Path, PathBuf};
    use std::process::Command;

    use super::*;
    use crate::store;

    /// A throwaway folder removed when the test ends, whatever happens.
    struct Scratch(PathBuf);

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn scratch(name: &str) -> (Scratch, PathBuf) {
        let root =
            std::env::temp_dir().join(format!("warpflow-task-read-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).expect("scratch folder");
        (Scratch(root.clone()), root)
    }

    fn git(dir: &Path, args: &[&str]) -> String {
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
        String::from_utf8_lossy(&output.stdout).into_owned()
    }

    /// A repository on `main` with one issue folder, and an `agent/01-demo`
    /// branch whose one commit adds a line to `src/lib.rs`.
    fn seed_repo(root: &Path) -> (PathBuf, PathBuf) {
        let repo = root.join("repo");
        fs::create_dir_all(repo.join("src")).expect("repository folder");
        git(&repo, &["init", "--initial-branch=main", "--quiet"]);
        git(&repo, &["config", "user.email", "probe@example.com"]);
        git(&repo, &["config", "user.name", "Reader Probe"]);
        git(&repo, &["config", "commit.gpgsign", "false"]);
        fs::write(repo.join("src/lib.rs"), "alpha\n").expect("main's file");

        let issue = repo.join(".scratch/demo");
        fs::create_dir_all(issue.join("issues")).expect("issue folder");
        fs::write(
            issue.join("spec.md"),
            "---\nstatus: ready-for-agent\n---\n\n# Demo run\n\nBody.\n",
        )
        .expect("spec.md");
        fs::write(
            issue.join("issues/01-demo.md"),
            "# 01: Demo\n\n**What to build:** the first task.\n\
             **Blocked by:** None\n**Status:** ready-for-agent\n**Category:** feature\n\
             **Branch:** agent/01-demo\n",
        )
        .expect("task 01");
        fs::write(
            issue.join("issues/02-later.md"),
            "# 02: Later\n\n**What to build:** the second task.\n\
             **Blocked by:** 01\n**Status:** needs-triage\n**Category:** feature\n",
        )
        .expect("task 02");
        git(&repo, &["add", "-A"]);
        git(&repo, &["commit", "--quiet", "-m", "seed"]);

        git(&repo, &["checkout", "-b", "agent/01-demo"]);
        fs::write(repo.join("src/lib.rs"), "alpha\nbeta\n").expect("branch's file");
        git(&repo, &["add", "-A"]);
        git(&repo, &["commit", "--quiet", "-m", "the branch's work"]);
        git(&repo, &["checkout", "main"]);
        (repo, issue)
    }

    fn scanned_run(repo: &Path) -> store::Run {
        let snapshot = store::scan(&[repo.to_path_buf()]);
        snapshot
            .runs()
            .next()
            .cloned()
            .expect("the scan sees the demo run")
    }

    #[test]
    fn reads_the_task_file_body_intent_and_branch_diff() {
        let (_scratch, root) = scratch("task");
        let (repo, issue) = seed_repo(&root);
        let run = scanned_run(&repo);

        let read = read_task(&repo, &issue, 1, &run).expect("task 01 reads");
        assert_eq!(read.file.as_deref(), Some("issues/01-demo.md"));
        let body = read.body.expect("the task has a body");
        assert!(body.contains("# 01: Demo"), "{body}");
        assert!(body.contains("**Branch:** agent/01-demo"), "{body}");
        assert_eq!(
            read.intent.as_deref(),
            Some("the first task."),
            "intent comes from the task's What to build paragraph"
        );

        assert_eq!(read.diff.task, 1);
        assert_eq!(read.diff.branch, "agent/01-demo");
        assert!(read.diff.exists);
        assert_eq!(read.diff.base, "main");
        assert_eq!(read.diff.commits, 1);
        assert_eq!(read.diff.files.len(), 1);
        assert_eq!(read.diff.files[0].path, "src/lib.rs");
        assert_eq!(read.diff.files[0].added, 1);
        assert_eq!(read.diff.files[0].removed, 0);

        let section =
            patch_section(&read.diff.patch, "src/lib.rs").expect("the file's patch section");
        assert!(section.contains("+beta"), "{section}");
        let lines = parse_patch_section(&section);
        assert_eq!(lines.len(), 2);
        assert_eq!(lines[0].kind, PatchKind::Context);
        assert_eq!(lines[0].text, "alpha");
        assert_eq!(lines[0].old_no, Some(1));
        assert_eq!(lines[0].new_no, Some(1));
        assert_eq!(lines[1].kind, PatchKind::Added);
        assert_eq!(lines[1].text, "beta");
        assert_eq!(lines[1].old_no, None);
        assert_eq!(lines[1].new_no, Some(2));
        assert!(
            patch_section(&read.diff.patch, "src/other.rs").is_none(),
            "another file's section is not this file's"
        );

        // Read-only: the checkout neither moved nor gained changes.
        assert_eq!(git(&repo, &["status", "--porcelain"]).trim(), "");
        assert_eq!(
            git(&repo, &["rev-parse", "--abbrev-ref", "HEAD"]).trim(),
            "main"
        );
    }

    #[test]
    fn a_task_without_a_branch_reads_as_absent_not_an_error() {
        let (_scratch, root) = scratch("no-branch");
        let (repo, issue) = seed_repo(&root);
        let run = scanned_run(&repo);

        let read = read_task(&repo, &issue, 2, &run).expect("task 02 still reads");
        assert_eq!(read.diff.task, 2);
        assert_eq!(read.diff.branch, "agent/02-later");
        assert!(
            !read.diff.exists,
            "no branch is the absent state, not an error"
        );
        assert!(read.diff.files.is_empty());
        assert_eq!(read.intent.as_deref(), Some("the second task."));
        assert_eq!(read.file.as_deref(), Some("issues/02-later.md"));
        assert!(read.conflicts.paths.is_empty());
    }

    #[test]
    fn an_unknown_task_is_a_named_error() {
        let (_scratch, root) = scratch("unknown");
        let (repo, issue) = seed_repo(&root);
        let run = scanned_run(&repo);

        let error = read_task(&repo, &issue, 9, &run)
            .err()
            .expect("task 09 does not exist");
        assert!(
            error.contains("task 09 is not in this issue folder"),
            "{error}"
        );
    }

    #[test]
    fn a_conflict_record_is_read_and_cleared_by_a_later_repair_or_a_resolved_task() {
        let (_scratch, root) = scratch("conflict");
        let (repo, issue) = seed_repo(&root);
        let run = scanned_run(&repo);
        let repairs = issue.join("repairs");
        fs::create_dir_all(&repairs).expect("repairs folder");
        fs::write(
            repairs.join("01.md"),
            "---\nstep: merge\ntask: 01\nattempt: 1\nof: 3\noutcome: conflicted\n\
             at: 2026-11-23T12:17:33Z\n---\n\n\
             # Repair 01: merge (attempt 1 of 3)\n\n~~~\nsrc/lib.rs\n~~~\n",
        )
        .expect("conflicted repair");

        let read = read_task(&repo, &issue, 1, &run).expect("task 01 reads");
        assert_eq!(
            read.conflicts.paths,
            vec!["src/lib.rs".to_owned()],
            "the repair's ~~~ block names the conflicting file"
        );
        assert!(read.conflicts.note.is_none());

        // A later repair for the task that did not conflict is the new state.
        fs::write(
            repairs.join("02.md"),
            "---\nstep: merge\ntask: 01\nattempt: 2\nof: 3\noutcome: blocked\n---\n\n\
             the merge was refused\n",
        )
        .expect("later repair");
        let cleared = read_task(&repo, &issue, 1, &run).expect("task 01 reads");
        assert!(
            cleared.conflicts.paths.is_empty(),
            "a later repair clears the earlier conflict"
        );

        // A conflict whose record names no path is said, not silently blank.
        fs::write(
            repairs.join("03.md"),
            "---\nstep: merge\ntask: 01\nattempt: 3\noutcome: conflicted\n---\n\n\
             the merge conflicted without a path list\n",
        )
        .expect("unnamed conflict");
        let unnamed = read_task(&repo, &issue, 1, &run).expect("task 01 reads");
        assert!(unnamed.conflicts.paths.is_empty());
        assert_eq!(
            unnamed.conflicts.note.as_deref(),
            Some("the engine recorded a conflict without naming the file")
        );

        // A resolved task's work landed; no conflict can be current.
        fs::write(
            repairs.join("04.md"),
            "---\nstep: merge\ntask: 01\nattempt: 4\noutcome: conflicted\n---\n\n\
             ~~~\nsrc/lib.rs\n~~~\n",
        )
        .expect("conflicted repair");
        let task_path = issue.join("issues/01-demo.md");
        let text = fs::read_to_string(&task_path).expect("task 01");
        fs::write(
            &task_path,
            text.replace("**Status:** ready-for-agent", "**Status:** resolved"),
        )
        .expect("resolved task 01");
        let resolved = read_task(&repo, &issue, 1, &run).expect("task 01 reads");
        assert!(
            resolved.conflicts.paths.is_empty(),
            "a resolved task keeps no current conflict"
        );
        assert!(resolved.conflicts.note.is_none());
    }

    const PINNED_WORKFLOW: &str = r#"schema = 3
name = "implement"
revision = 1

[[step]]
id = "code"
kind = "harness"
skill = "code"

[[step]]
id = "pinned-gate"
kind = "gate"
command = "cargo test --pinned"
depends_on = ["code"]
per_task = true

[[step]]
id = "later-gate"
kind = "gate"
command = "cargo test --later"
depends_on = ["code"]
per_task = true
"#;

    const TEMPLATE_WORKFLOW: &str = r#"schema = 3
name = "implement"
revision = 2

[[step]]
id = "template-gate"
kind = "gate"
command = "cargo test --template"
per_task = true
"#;

    #[test]
    fn gates_come_from_the_pinned_workflow_with_the_runs_last_outcome() {
        let (_scratch, root) = scratch("gates");
        let (repo, issue) = seed_repo(&root);
        fs::write(
            warp_flow_core::layout::pinned_workflow(&issue),
            PINNED_WORKFLOW,
        )
        .expect("the run's pinned workflow");
        fs::create_dir_all(warp_flow_core::layout::dir(&repo)).expect("the .flow folder");
        fs::write(
            warp_flow_core::layout::workflow_file(&repo),
            TEMPLATE_WORKFLOW,
        )
        .expect("the repository template");
        fs::write(
            issue.join("run.md"),
            "---\nissue: demo\nworkflow: implement\nrevision: 1\nstep: pinned-gate\n\
             status: blocked\nstarted: 2026-12-19 10:00\nupdated: 2026-12-19 10:05\n---\n\n\
             # Run: implement\n\n## Log\n\n| Step | Task | Attempt | Outcome | At |\n\
             | --- | --- | --- | --- | --- |\n\
             | pinned-gate | — | 1 | passed | 2026-12-19 10:05 |\n",
        )
        .expect("run.md");
        let run = scanned_run(&repo);

        let read = read_task(&repo, &issue, 1, &run).expect("task 01 reads");
        assert!(read.gates.note.is_none());
        assert_eq!(read.gates.gates.len(), 2);
        let passed = &read.gates.gates[0];
        assert_eq!(passed.name, "pinned-gate");
        assert_eq!(passed.command, "cargo test --pinned");
        assert_eq!(passed.timeout_secs, 900);
        assert_eq!(passed.state, store::StepState::Done);
        assert_eq!(passed.outcome, "passed");
        let idle = &read.gates.gates[1];
        assert_eq!(idle.name, "later-gate");
        assert_eq!(idle.state, store::StepState::Idle);
        assert_eq!(idle.outcome, "not run yet");
        assert!(
            !read
                .gates
                .gates
                .iter()
                .any(|gate| gate.name == "template-gate"),
            "the template edited after the run started is not the run's graph"
        );
    }

    #[test]
    fn a_stale_read_is_dropped_once_a_newer_one_starts() {
        let mut generation = ReadGeneration::default();
        let first = generation.begin();
        assert!(generation.is_current(first));

        let second = generation.begin();
        assert_ne!(first, second, "every read gets a new token");
        assert!(
            !generation.is_current(first),
            "a slow answer for an older read is stale"
        );
        assert!(generation.is_current(second), "the newest read is current");
    }

    const DESK_WORKFLOW: &str = r#"schema = 3
name = "implement"
revision = 1
max_parallel = 1

[[step]]
id = "code"
kind = "harness"
skill = "code"
per_task = true

[[step]]
id = "lint"
kind = "harness"
skill = "code"
per_task = true
depends_on = ["code"]

[[step]]
id = "review"
kind = "harness"
skill = "review"
per_task = true
produces = "review.md"
depends_on = ["lint"]

[[step.edges]]
to = "code"
when = "verdict_changes"
max = 2
"#;

    /// A review-desk fixture: the pinned flow, run.md with one review row and
    /// a real branch for task 01. The caller adds archives/findings.
    fn desk_fixture(name: &str) -> (Scratch, PathBuf, PathBuf, store::Run) {
        let (scratch, root) = scratch(name);
        let (repo, issue) = seed_repo(&root);
        fs::write(
            warp_flow_core::layout::pinned_workflow(&issue),
            DESK_WORKFLOW,
        )
        .expect("the pinned workflow");
        fs::write(
            issue.join("run.md"),
            "---\nissue: demo\nworkflow: implement\nrevision: 1\nstatus: blocked\n\
             step: review\nmax_attempts: 5\nstarted: 2026-12-19T10:00:00Z\n\
             updated: 2026-12-19T10:05:00Z\n---\n\n# Run: implement\n\n## Log\n\n\
             | Step | Task | Attempt | Outcome | At |\n\
             | --- | --- | --- | --- | --- |\n\
             | code | 01 | 1 | done | 2026-12-19T10:01:00Z |\n\
             | lint | 01 | 1 | done | 2026-12-19T10:02:00Z |\n\
             | review | 01 | 1 | done | 2026-12-19T10:03:00Z |\n",
        )
        .expect("run.md");
        let run = scanned_run(&repo);
        (scratch, repo, issue, run)
    }

    fn evidence_text(step: &str, attempt: u32, round: u32, outcome: &str, output: &str) -> String {
        format!(
            "---\nstep: {step}\ntask: 01\nkind: harness\nattempt: {attempt}\nround: {round}\n\
             outcome: {outcome}\nstarted: 2026-12-19T10:0{round}:00Z\n\
             finished: 2026-12-19T10:0{round}:01Z\nduration_ms: {}\n---\n\n\
             # Step evidence: {step} · task 01\n\nAttempt {attempt} · round {round} · {outcome}\n\n\
             ## Output (last 20 lines)\n\n{output}\n",
            round * 100
        )
    }

    #[test]
    fn review_delta_counts_commits_since_the_archived_head_and_explains_fallbacks() {
        let (scratch, repo, issue, _run) = desk_fixture("delta");
        let reviewed = git(&repo, &["rev-parse", "agent/01-demo"])
            .trim()
            .to_owned();
        fs::create_dir_all(issue.join("attempts")).expect("attempts folder");
        fs::write(
            issue.join("attempts/review-01-a1.md"),
            format!(
                "---\nverdict: ready\n---\n\n# Review\n\nBranch: agent/01-demo\nHEAD: {reviewed}\n\nReviewed.\n"
            ),
        )
        .expect("review archive");

        // One new commit on the task branch after the archived review.
        git(&repo, &["checkout", "agent/01-demo"]);
        fs::write(repo.join("src/lib.rs"), "alpha\nbeta\ngamma\n").expect("new branch file");
        git(&repo, &["add", "src/lib.rs"]);
        git(&repo, &["commit", "--quiet", "-m", "new work after review"]);
        let tip = git(&repo, &["rev-parse", "HEAD"]).trim().to_owned();
        git(&repo, &["checkout", "main"]);
        let run = scanned_run(&repo);
        let read = read_review_desk(&repo, &issue, 1, &run);
        assert_eq!(
            read.delta,
            ReviewDelta::CommitsSince {
                step: "review".to_owned(),
                round: 1,
                archive: "attempts/review-01-a1.md".to_owned(),
                head: reviewed.clone(),
                branch: "agent/01-demo".to_owned(),
                commits: 1,
            },
            "the banner is the archive's HEAD and the real new commit count"
        );
        assert!(
            read.delta.banner().contains("1 commit since"),
            "{}",
            read.delta.banner()
        );
        assert_ne!(reviewed, tip);
        // Read-only: the checkout and branch are untouched.
        assert_eq!(
            git(&repo, &["rev-parse", "--abbrev-ref", "HEAD"]).trim(),
            "main"
        );
        assert_eq!(git(&repo, &["rev-parse", "agent/01-demo"]).trim(), tip);

        // Missing HEAD: line: a sentence, not an invented commit or count.
        fs::write(
            issue.join("attempts/review-01-a1.md"),
            "---\nverdict: ready\n---\n\n# Review\n\nBranch: agent/01-demo\n\nNo head line.\n",
        )
        .expect("archive without HEAD");
        let missing_head = read_review_desk(&repo, &issue, 1, &run);
        assert!(matches!(
            missing_head.delta,
            ReviewDelta::MissingHead { round: 1, .. }
        ));
        assert!(missing_head.delta.banner().contains("no `HEAD:` line"));

        // A HEAD commit on main after the branch forked is not an ancestor.
        fs::write(repo.join("src/main-only.rs"), "main only\n").expect("main file");
        git(&repo, &["add", "-A"]);
        git(
            &repo,
            &["commit", "--quiet", "-m", "main moved after the branch"],
        );
        let main_tip = git(&repo, &["rev-parse", "HEAD"]).trim().to_owned();
        fs::write(
            issue.join("attempts/review-01-a1.md"),
            format!("---\nverdict: ready\n---\n\n# Review\n\nHEAD: {main_tip}\n\nReviewed main.\n"),
        )
        .expect("archive with a non-ancestor HEAD");
        let not_ancestor = read_review_desk(&repo, &issue, 1, &run);
        assert!(
            matches!(not_ancestor.delta, ReviewDelta::NotAncestor { .. }),
            "{:?}",
            not_ancestor.delta
        );
        let banner = not_ancestor.delta.banner();
        assert!(banner.contains("not an ancestor"), "{banner}");
        assert!(banner.contains("agent/01-demo"), "{banner}");

        // No archive at all: say so, never show zero commits as a real count.
        fs::remove_dir_all(issue.join("attempts")).expect("remove archives");
        let no_archive = read_review_desk(&repo, &issue, 1, &run);
        assert_eq!(
            no_archive.delta,
            ReviewDelta::NoArchive {
                step: "review".to_owned()
            }
        );
        drop(scratch);
    }

    #[test]
    fn findings_rail_reads_engine_findings_and_review_artifacts_with_real_locations() {
        let (_scratch, _repo, issue, run) = desk_fixture("findings");
        fs::create_dir_all(issue.join("findings")).expect("findings folder");
        fs::write(
            issue.join("findings/01.md"),
            "---\nkind: finding\nstep: review\ntask: 01\nround: 1\nbudget: 2\n\
             edge: verdict_changes:code\nsource: request-changes\nat: 2026-12-20T10:00:00Z\n\
             file: src/lib.rs\nline: 2\n---\n\n\
             # Finding 01: review sent task 01 back to `code` (round 1 of 2)\n\n\
             A person requested changes on task 01 `Demo` and wrote:\n\n\
             Return the spawn error.\n",
        )
        .expect("engine finding");
        fs::write(
            issue.join("findings/02.md"),
            "---\nkind: finding\nstep: review\ntask: 01\nround: 2\n\
             source: request-changes\nat: 2026-12-20T11:00:00Z\ndisposition: invalid\n---\n\n\
             # Finding 02\n\nA person requested changes on task 01 `Demo` and wrote:\n\n\
             `src/lib.rs:7` fix the edge case.\n",
        )
        .expect("second finding");
        fs::create_dir_all(issue.join("attempts")).expect("attempts folder");
        let head = git(&_repo, &["rev-parse", "agent/01-demo"])
            .trim()
            .to_owned();
        fs::write(
            issue.join("attempts/review-01-a1.md"),
            format!(
                "---\nverdict: changes\n---\n\n# Review\n\nBranch: agent/01-demo\nHEAD: {head}\n\n\
                 - `src/extra.rs:9` cover the error path\n- `src/lib.rs:12` keep the return value\n"
            ),
        )
        .expect("review archive");
        fs::write(
            issue.join("review-01.md"),
            "---\nverdict: changes\n---\n\n# Review\n\nBranch: agent/01-demo\nHEAD: same\n\n\
             - `src/lib.rs:14` tighten the check\n",
        )
        .expect("canonical review artifact");

        let read = read_review_desk(&_repo, &issue, 1, &run);
        let engine: Vec<_> = read
            .findings
            .iter()
            .filter(|finding| matches!(finding.origin, FindingOrigin::EngineRecorded { .. }))
            .collect();
        assert_eq!(engine.len(), 2);
        let first = engine[0];
        assert_eq!(first.id, "finding-01");
        assert_eq!(first.step.as_deref(), Some("review"));
        assert_eq!(first.task, Some(1));
        assert_eq!(first.round, Some(1));
        assert_eq!(first.budget, Some(2));
        assert_eq!(first.edge.as_deref(), Some("verdict_changes:code"));
        assert_eq!(first.source.as_deref(), Some("request-changes"));
        assert_eq!(first.at.as_deref(), Some("2026-12-20T10:00:00Z"));
        assert_eq!(first.file.as_deref(), Some("src/lib.rs"));
        assert_eq!(first.line, Some(2));
        assert_eq!(first.note, "Return the spawn error.");
        assert!(
            first.disposition.is_none(),
            "no state is invented in the rail"
        );
        assert_eq!(
            first.origin.file(),
            "findings/01.md",
            "the row names its real source file"
        );

        let second = engine[1];
        assert_eq!(second.file.as_deref(), Some("src/lib.rs"));
        assert_eq!(second.line, Some(7), "a location in the note is parsed");
        assert_eq!(
            second.disposition.as_deref(),
            Some("invalid"),
            "a recorded disposition is read as recorded, never inferred"
        );
        assert!(second.label().contains("recorded disposition invalid"));

        let reviews: Vec<_> = read
            .findings
            .iter()
            .filter(|finding| matches!(finding.origin, FindingOrigin::ReviewArtifact { .. }))
            .collect();
        assert_eq!(reviews.len(), 3, "two archive items and one canonical item");
        assert!(
            reviews.iter().any(|finding| {
                finding.file.as_deref() == Some("src/extra.rs")
                    && finding.line == Some(9)
                    && finding.round == Some(1)
                    && finding.note.contains("cover the error path")
            }),
            "the archive's item carries file, line and round"
        );
        assert!(
            reviews.iter().any(|finding| {
                finding.file.as_deref() == Some("src/lib.rs")
                    && finding.line == Some(14)
                    && finding.note.contains("tighten the check")
            }),
            "the canonical artifact is read too when it differs from the archive"
        );
        for finding in &reviews {
            assert!(finding.disposition.is_none());
            assert_eq!(finding.task, Some(1));
            assert_eq!(finding.step.as_deref(), Some("review"));
        }
    }

    #[test]
    fn attempt_compare_reads_previous_and_current_archives_with_missing_fallback() {
        let (_scratch, _repo, issue, run) = desk_fixture("compare");
        fs::create_dir_all(issue.join("attempts")).expect("attempts folder");
        fs::create_dir_all(issue.join("steps")).expect("steps folder");
        fs::write(
            issue.join("attempts/code-task-01-a1.md"),
            evidence_text("code", 1, 1, "done", "old output"),
        )
        .expect("first code archive");
        fs::write(
            issue.join("attempts/code-task-01-a2.md"),
            evidence_text("code", 2, 2, "done", "new output"),
        )
        .expect("second code archive");
        fs::write(
            issue.join("steps/review-task-01.md"),
            evidence_text("review", 1, 2, "done", "review output"),
        )
        .expect("canonical review record");

        let read = read_review_desk(&_repo, &issue, 1, &run);
        let code = read.attempts.get("code").expect("code comparison");
        let previous = code.previous.record().expect("previous code archive");
        assert_eq!(previous.source, "attempts/code-task-01-a1.md");
        assert!(!previous.canonical);
        assert_eq!(previous.round, Some(1));
        assert_eq!(previous.attempt, 1);
        assert_eq!(previous.outcome, "done");
        assert_eq!(previous.output.as_deref(), Some("old output"));
        assert_eq!(previous.duration_ms, 100);
        let current = code.current.record().expect("current code archive");
        assert_eq!(current.source, "attempts/code-task-01-a2.md");
        assert_eq!(current.round, Some(2));
        assert_eq!(current.output.as_deref(), Some("new output"));
        assert_eq!(current.duration_ms, 200);

        let review = read.attempts.get("review").expect("review comparison");
        assert!(
            review.previous.missing_reason().is_some(),
            "one canonical record has no earlier archive: {:?}",
            review.previous
        );
        let current = review.current.record().expect("canonical fallback record");
        assert!(
            current.canonical,
            "the current side names the canonical fallback"
        );
        assert_eq!(current.source, "steps/review-task-01.md");
        assert!(current.source_label().contains("no archive copy"));
        assert_eq!(current.output.as_deref(), Some("review output"));

        let lint = read.attempts.get("lint").expect("lint comparison");
        assert_eq!(lint.previous.record(), None);
        assert_eq!(lint.current.record(), None);
        let reason = lint.current.missing_reason().unwrap_or_default();
        assert!(
            reason.contains("No attempt archive or step record"),
            "{reason}"
        );
        assert_eq!(
            read.attempt_steps
                .iter()
                .map(|step| (step.id.as_str(), step.archives, step.has_record))
                .collect::<Vec<_>>(),
            vec![("code", 2, true), ("lint", 0, false), ("review", 0, true)]
        );
        assert_eq!(
            crate::ui::changes_model::default_attempt_step(&read.attempt_steps).as_deref(),
            Some("code")
        );
    }

    #[test]
    fn patch_section_matches_exact_paths_across_quoting_styles() {
        let patch = concat!(
            "diff --git a/src/foo b/src/foo\n",
            "--- a/src/foo\n",
            "+++ b/src/foo\n",
            "@@ -1 +1 @@\n",
            "-old foo\n",
            "+new foo\n",
            "diff --git a/src/foo.txt b/src/foo.txt\n",
            "--- a/src/foo.txt\n",
            "+++ b/src/foo.txt\n",
            "@@ -1 +1 @@\n",
            "-old txt\n",
            "+new txt\n",
            "diff --git a/src/türkçe.rs b/src/türkçe.rs\n",
            "--- a/src/türkçe.rs\n",
            "+++ b/src/türkçe.rs\n",
            "@@ -0,0 +1 @@\n",
            "+pub fn turkce() {}\n",
            "diff --git \"a/src/my file.rs\" \"b/src/my file.rs\"\n",
            "--- \"a/src/my file.rs\"\n",
            "+++ \"b/src/my file.rs\"\n",
            "@@ -0,0 +1 @@\n",
            "+pub fn spaced() {}\n",
            "diff --git \"a/src/a\\\"b\\\\c.rs\" \"b/src/a\\\"b\\\\c.rs\"\n",
            "--- \"a/src/a\\\"b\\\\c.rs\"\n",
            "+++ \"b/src/a\\\"b\\\\c.rs\"\n",
            "@@ -0,0 +1 @@\n",
            "+pub fn quoted() {}\n",
            "diff --git a/src/old.rs b/src/new.rs\n",
            "similarity index 100%\n",
            "rename from src/old.rs\n",
            "rename to src/new.rs\n",
        );

        let foo = patch_section(patch, "src/foo").expect("foo section");
        assert!(foo.contains("+new foo"), "{foo}");
        assert!(!foo.contains("+new txt"), "{foo}");

        let foo_txt = patch_section(patch, "src/foo.txt").expect("foo.txt section");
        assert!(foo_txt.contains("+new txt"), "{foo_txt}");
        assert!(patch_section(patch, "src/fo").is_none());
        assert!(patch_section(patch, "src/foo.tx").is_none());

        let turkce = patch_section(patch, "src/türkçe.rs").expect("non-ASCII section");
        assert!(turkce.contains("+pub fn turkce() {}"), "{turkce}");

        let spaced = patch_section(patch, "src/my file.rs").expect("quoted spaced section");
        assert!(spaced.contains("+pub fn spaced() {}"), "{spaced}");
        assert!(patch_section(patch, "src/my file").is_none());

        let escaped = patch_section(patch, "src/a\"b\\c.rs").expect("escaped quote section");
        assert!(escaped.contains("+pub fn quoted() {}"), "{escaped}");

        let renamed = patch_section(patch, "src/new.rs").expect("rename target section");
        assert!(renamed.contains("rename to src/new.rs"), "{renamed}");
        assert!(patch_section(patch, "src/new").is_none());
        assert!(patch_section(patch, "src/old.rs").is_some());
    }

    #[test]
    fn patch_section_handles_unquoted_spaces_and_octal_escapes() {
        let patch = concat!(
            "diff --git a/src/plain name.rs b/src/plain name.rs\n",
            "+plain\n",
            "diff --git \"a/src/t\\303\\274rk\\303\\247e.rs\" \"b/src/t\\303\\274rk\\303\\247e.rs\"\n",
            "+octal\n",
        );
        let plain = patch_section(patch, "src/plain name.rs").expect("unquoted spaced path");
        assert!(plain.contains("+plain"), "{plain}");
        assert!(!plain.contains("+octal"), "{plain}");
        let octal = patch_section(patch, "src/türkçe.rs").expect("octal quoted path");
        assert!(octal.contains("+octal"), "{octal}");
    }
}
