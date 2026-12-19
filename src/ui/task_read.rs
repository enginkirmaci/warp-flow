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

use std::fs;
use std::path::{Path, PathBuf};

use warp_flow_core::artifact::{Document, Issue};
use warp_flow_core::diff::{FileStatus, TaskDiff, task_diff};
use warp_flow_core::graph::StepKind;
use warp_flow_core::worktree::Repo;

use crate::store::{self, StepState};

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
    #[cfg_attr(
        not(test),
        expect(
            dead_code,
            reason = "the shared reader keeps the task body for the step record and probes; the Changes desk shows diffs, not the task file"
        )
    )]
    pub(crate) body: Option<String>,
    /// The task file's path inside the issue folder (`issues/01-demo.md`).
    #[cfg_attr(
        not(test),
        expect(
            dead_code,
            reason = "the shared reader keeps the task path for the step record and probes; the Changes desk shows diffs, not the task file"
        )
    )]
    pub(crate) file: Option<String>,
    /// The task's `**What to build:**` paragraph, from the scanned run.
    #[cfg_attr(
        not(test),
        expect(
            dead_code,
            reason = "the shared reader keeps intent for the step record and probes; the Changes task rail reads the scanned task row"
        )
    )]
    pub(crate) intent: Option<String>,
    /// The branch's reading against the recorded base, including the
    /// `exists: false` state.
    pub(crate) diff: TaskDiff,
    /// The run's latest conflict record for this task, plus any unmerged file.
    pub(crate) conflicts: ConflictRead,
    /// The run's gates with this run's last outcome for each.
    #[cfg_attr(
        not(test),
        expect(
            dead_code,
            reason = "the gates moved to the Run step record; the shared reader still returns them for probes and later consumers"
        )
    )]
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
    #[cfg_attr(
        not(test),
        expect(
            dead_code,
            reason = "the gates moved to the Run step record; the shared reader still returns them for probes and later consumers"
        )
    )]
    pub(crate) gates: Vec<GateView>,
    /// Why there are no gates to draw, in one line.
    #[cfg_attr(
        not(test),
        expect(
            dead_code,
            reason = "the gates moved to the Run step record; the shared reader still returns them for probes and later consumers"
        )
    )]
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
            inside = line.contains(&format!(" b/{path}")) || line.contains(&format!(" a/{path}"));
        }
        if inside {
            section.push_str(line);
        }
    }
    (!section.is_empty()).then_some(section)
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
}
