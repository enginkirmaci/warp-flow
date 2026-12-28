//! Reading one issue folder's markdown: its documents, log table, workflow,
//! questions, tasks, sessions and repairs.

use std::fs;
use std::path::{Path, PathBuf};

use warp_flow_core::artifact::{Document, Issue, Task};
use warp_flow_core::evidence::StepEvidence;
use warp_flow_core::flows::FlowSet;
use warp_flow_core::graph::Workflow;
use warp_flow_core::layout;

use super::folder_name;
use super::model::{Question, Repair, Run, RunRow, Session, TaskRow};

/// Whether one log row is an attempt the engine actually spent.
///
/// An "attempt" is work the engine tried, not every log row: a `sent-back` row
/// records the edge a step took, a `waiting` row says a question was asked, and
/// a `skipped` row is a disabled step that never ran. Counting those made a
/// three-round rework read as six attempts. This is the one rule the scan and
/// the run screen's blocked card share, so the two cannot disagree about how
/// much of a budget is spent.
pub fn is_attempt_row(row: &RunRow) -> bool {
    !row.outcome.starts_with("sent-back:") && row.outcome != "skipped" && row.outcome != "waiting"
}

/// How many attempts one step has recorded in `run`.
pub fn step_attempts(run: &Run, step: &str) -> usize {
    run.rows
        .iter()
        .filter(|row| row.step == step && is_attempt_row(row))
        .count()
}

/// A parsed artifact: the body the detail renders and, when the file has one,
/// its front matter. A malformed document keeps its raw text as the body and
/// records the parse problem, so one bad fence never hides a run.
pub(super) struct DocView {
    pub(super) body: String,
    document: Option<Document>,
}

impl DocView {
    pub(super) fn value(&self, key: &str) -> Option<&str> {
        self.document.as_ref().and_then(|doc| doc.front.get(key))
    }
}

pub(super) fn read_doc(path: &Path, note: &mut Option<String>) -> Option<DocView> {
    let text = fs::read_to_string(path).ok()?;
    match Document::parse(&text) {
        Ok(document) => {
            let body = document.body.clone();
            Some(DocView {
                body,
                document: Some(document),
            })
        }
        Err(error) => {
            note.get_or_insert_with(|| format!("{}: {error}", path.display()));
            Some(DocView {
                body: text,
                document: None,
            })
        }
    }
}

/// The first `# ` heading of a markdown body.
pub(super) fn first_heading(body: &str) -> Option<String> {
    body.lines().find_map(|line| {
        line.strip_prefix("# ")
            .map(str::trim)
            .filter(|heading| !heading.is_empty())
            .map(str::to_owned)
    })
}

/// A run's title: `spec.md`'s front-matter `title:`, else the first `# `
/// heading of its body, else the folder id.
///
/// The title is the run's identity and it is data, so it has one schema rather
/// than "whatever heading the body opens with": a brief that starts
/// `# Implementation plan` must not rename its run. `folder` is the fallback
/// the caller already knows (the folder name, or the question's file name). A
/// malformed spec has no keys to read and keeps the heading its body shows; a
/// blank `title:` is no title, not an empty one.
pub(super) fn title_of(spec: Option<&DocView>, folder: &str) -> String {
    let titled = spec
        .and_then(|doc| doc.value("title"))
        .map(str::trim)
        .filter(|title| !title.is_empty());
    if let Some(title) = titled {
        return title.to_owned();
    }
    spec.and_then(|doc| first_heading(&doc.body))
        .unwrap_or_else(|| folder.to_owned())
}

/// `run.md`'s workflow and revision, when it records one.
pub(super) fn workflow_name(document: Option<&DocView>) -> Option<String> {
    let name = document.and_then(|doc| doc.value("workflow"))?;
    Some(match document.and_then(|doc| doc.value("revision")) {
        Some(revision) => format!("{name}@{revision}"),
        None => name.to_owned(),
    })
}

/// Read the workflow a run uses: its own pinned copy, else the repository's
/// default flow.
///
/// An existing `<issue>/workflow.toml` always wins and is never replaced by a
/// repository flow. Without a pin the repository's default is resolved through
/// the engine's flow set: the legacy `.flow/workflow.toml`, else the sole named
/// flow. Multiple named flows with no legacy default are an honest note naming
/// them, never a silent choice of one; a broken default is its own error, not
/// a fallback to another flow. A missing or unreadable flow is a note and a
/// log-only fallback, never a failed scan.
pub(super) fn read_workflow(
    dir: &Path,
    root: Option<&Path>,
    note: &mut Option<String>,
) -> Option<(Workflow, PathBuf)> {
    // The run's own copy first: that is the revision it started on. A folder
    // that carries none resolves the repository's default flow, which is what
    // a run started by hand or by the CLI uses.
    let copy = layout::pinned_workflow(dir);
    if copy.is_file() {
        return match Workflow::read(&copy) {
            Ok(workflow) => Some((workflow, copy)),
            Err(_) => {
                // The screen states this in one line; a TOML error's own text
                // can span several, so it is not carried into the row.
                note.get_or_insert_with(|| {
                    "workflow.toml could not be read — showing the run log's steps.".to_owned()
                });
                None
            }
        };
    }
    // A folder that is not a git repository has no repository flow set to
    // resolve; only a pin could supply a graph.
    let Some(repo_root) = root else {
        note.get_or_insert_with(|| {
            "workflow.toml is missing — showing the run log's steps.".to_owned()
        });
        return None;
    };
    let set = match FlowSet::discover(repo_root) {
        Ok(set) => set,
        Err(error) => {
            note.get_or_insert_with(|| {
                format!(
                    "the repository's flows could not be read — showing the run log's steps: \
                     {error}"
                )
            });
            return None;
        }
    };
    if set.is_empty() {
        note.get_or_insert_with(|| {
            "workflow.toml is missing — showing the run log's steps.".to_owned()
        });
        return None;
    }
    match set.resolve_default() {
        Ok(resolved) => Some((resolved.workflow, resolved.path)),
        Err(error) => {
            note.get_or_insert_with(|| {
                format!(
                    "the repository's default flow could not be read — showing the run log's \
                     steps: {error}"
                )
            });
            None
        }
    }
}

/// The five-cell rows of `run.md`'s log table, header and separator dropped.
pub(super) fn table_rows(body: &str) -> Vec<RunRow> {
    let mut rows = Vec::new();
    for line in body.lines() {
        let line = line.trim();
        if !line.starts_with('|') || !line.ends_with('|') {
            continue;
        }
        let cells: Vec<&str> = line.trim_matches('|').split('|').map(str::trim).collect();
        if cells.len() != 5 || cells[0] == "Step" {
            continue;
        }
        if cells
            .iter()
            .all(|cell| !cell.is_empty() && cell.chars().all(|c| c == '-' || c == ':'))
        {
            continue;
        }
        rows.push(RunRow {
            step: cells[0].to_owned(),
            task: cells[1].to_owned(),
            attempt: cells[2].to_owned(),
            outcome: cells[3].to_owned(),
            at: cells[4].to_owned(),
        });
    }
    rows
}

/// Every `state: open` question, in file-name order.
pub(super) fn open_questions(dir: &Path, note: &mut Option<String>) -> Vec<Question> {
    let Ok(entries) = fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut paths: Vec<PathBuf> = entries
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| path.extension().and_then(|ext| ext.to_str()) == Some("md"))
        .collect();
    paths.sort();

    let mut questions = Vec::new();
    for path in paths {
        let Some(document) = read_doc(&path, note) else {
            continue;
        };
        if document.value("state") != Some("open") {
            continue;
        }
        let title = first_heading(&document.body).unwrap_or_else(|| folder_name(&path));
        questions.push(Question {
            path,
            kind: document.value("kind").unwrap_or("question").to_owned(),
            title,
            body: document.body.clone(),
            asked_by: document.value("asked_by").unwrap_or("a step").to_owned(),
            task: document.value("task").map(str::to_owned),
            options: question_options(&document),
        });
    }
    questions
}

/// The `options:` entries: comma-separated, trimmed, empty entries dropped.
fn question_options(document: &DocView) -> Vec<String> {
    document
        .value("options")
        .map(|raw| {
            raw.split(',')
                .map(str::trim)
                .filter(|option| !option.is_empty())
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default()
}

/// Every `sessions/<step>[-task-NN].md` the run recorded, oldest first.
///
/// One bad file is a note, not a failed scan: the run still shows what it has.
/// Order is by the recorded `updated` stamp (then step and task), because the
/// file names sort by step id and that is not the order the steps ran in.
pub(super) fn read_sessions(dir: &Path, note: &mut Option<String>) -> Vec<Session> {
    let entries = match std::fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Vec::new(),
        Err(error) => {
            note.get_or_insert_with(|| format!("{}: {error}", dir.display()));
            return Vec::new();
        }
    };
    let mut sessions = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        if path.extension().and_then(|ext| ext.to_str()) != Some("md") {
            continue;
        }
        let text = match std::fs::read_to_string(&path) {
            Ok(text) => text,
            Err(error) => {
                note.get_or_insert_with(|| format!("{}: {error}", path.display()));
                continue;
            }
        };
        let document = match Document::parse(&text) {
            Ok(document) => document,
            Err(error) => {
                note.get_or_insert_with(|| format!("{}: {error}", path.display()));
                continue;
            }
        };
        sessions.push(Session {
            session: document.front.get("session").unwrap_or("—").to_owned(),
            harness: document.front.get("harness").unwrap_or("—").to_owned(),
            step: document.front.get("step").unwrap_or("—").to_owned(),
            task: document.front.get("task").map(str::to_owned),
            attempt: document.front.get("attempt").unwrap_or("—").to_owned(),
            status: document.front.get("status").unwrap_or("—").to_owned(),
            updated: document.front.get("updated").unwrap_or("").to_owned(),
            text: document.body.trim().to_owned(),
            path: path.clone(),
        });
    }
    sessions.sort_by(|left, right| {
        left.updated
            .cmp(&right.updated)
            .then_with(|| left.step.cmp(&right.step))
            .then_with(|| left.task.cmp(&right.task))
    });
    sessions
}

/// Every `repairs/<NN>.md` the engine wrote, oldest first.
///
/// One bad file is a note, not a failed scan. The order is the recorded `at`
/// stamp (then the attempt number), because the file number is the engine's
/// own sequence and a repair may be appended to a resumed run later.
pub(super) fn read_repairs(dir: &Path, note: &mut Option<String>) -> Vec<Repair> {
    let entries = match std::fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Vec::new(),
        Err(error) => {
            note.get_or_insert_with(|| format!("{}: {error}", dir.display()));
            return Vec::new();
        }
    };
    let mut repairs = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        if path.extension().and_then(|ext| ext.to_str()) != Some("md") {
            continue;
        }
        let text = match std::fs::read_to_string(&path) {
            Ok(text) => text,
            Err(error) => {
                note.get_or_insert_with(|| format!("{}: {error}", path.display()));
                continue;
            }
        };
        let document = match Document::parse(&text) {
            Ok(document) => document,
            Err(error) => {
                note.get_or_insert_with(|| format!("{}: {error}", path.display()));
                continue;
            }
        };
        // The body opens with the engine's own heading and then the reason;
        // the reason is what a person reads on the blocked card.
        let summary = document
            .body
            .lines()
            .skip_while(|line| line.trim().is_empty() || line.trim_start().starts_with('#'))
            .collect::<Vec<_>>()
            .join("\n")
            .trim()
            .to_owned();
        repairs.push(Repair {
            step: document.front.get("step").unwrap_or("—").to_owned(),
            task: document.front.get("task").map(str::to_owned),
            attempt: document.front.get("attempt").unwrap_or("—").to_owned(),
            of: document.front.get("of").unwrap_or("—").to_owned(),
            outcome: document.front.get("outcome").unwrap_or("—").to_owned(),
            at: document.front.get("at").unwrap_or("").to_owned(),
            summary,
            path: path.clone(),
        });
    }
    repairs.sort_by(|left, right| {
        left.at
            .cmp(&right.at)
            .then_with(|| left.step.cmp(&right.step))
            .then_with(|| left.attempt.cmp(&right.attempt))
    });
    repairs
}

/// Every step evidence file under `steps/`, one per step/task.
///
/// One bad file is a note, not a failed scan: the rest of the run still shows
/// what it recorded. Evidence is read-only for the window and never enters the
/// Documents list, which keeps its own fixed folder set.
pub(super) fn read_evidence(dir: &Path, note: &mut Option<String>) -> Vec<StepEvidence> {
    let entries = match fs::read_dir(dir) {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Vec::new(),
        Err(error) => {
            note.get_or_insert_with(|| format!("{}: {error}", dir.display()));
            return Vec::new();
        }
    };
    let mut evidence = Vec::new();
    for entry in entries.flatten() {
        let path = entry.path();
        if path.extension().and_then(|ext| ext.to_str()) != Some("md") {
            continue;
        }
        match StepEvidence::read(&path) {
            Ok(read) => evidence.push(read),
            Err(error) => {
                note.get_or_insert_with(|| format!("{}: {error}", path.display()));
            }
        }
    }
    evidence.sort_by(|left, right| {
        left.step
            .cmp(&right.step)
            .then_with(|| left.task.cmp(&right.task))
            .then_with(|| left.attempt.cmp(&right.attempt))
    });
    evidence
}

/// `tasks.md` when the run has one, else a markdown summary of the task files.
/// The counts come from the task files themselves; a malformed task folder is
/// noted and reads as no tasks.
pub(super) fn read_tasks(
    dir: &Path,
    repo_root: Option<&Path>,
    note: &mut Option<String>,
) -> (String, Vec<TaskRow>, usize) {
    let authored = read_doc(&dir.join("tasks.md"), note).map(|doc| doc.body);
    match Issue::open(dir) {
        Ok(issue) => {
            let tasks = issue.tasks();
            let done = tasks
                .iter()
                .filter(|task| task.status.is_resolved())
                .count();
            let rows = tasks
                .iter()
                .map(|task| {
                    let worktree = task.branch.as_deref().and_then(|branch| {
                        let root = repo_root?;
                        let path = warp_flow_core::worktree::path_for_branch(root, branch);
                        path.is_dir().then_some(path)
                    });
                    TaskRow {
                        number: task.number,
                        title: task.title.clone(),
                        intent: task_intent(&task.path),
                        status: task.status,
                        skipped: task.skipped.clone(),
                        blocked_by: task.blocked_by.clone(),
                        branch: task.branch.clone(),
                        worktree,
                    }
                })
                .collect();
            let markdown = authored.unwrap_or_else(|| synthesize_tasks(tasks));
            (markdown, rows, done)
        }
        Err(error) => {
            note.get_or_insert_with(|| error.to_string());
            (
                authored.unwrap_or_else(|| "# Tasks\n\nTask files could not be read.\n".to_owned()),
                Vec::new(),
                0,
            )
        }
    }
}

/// The task's `**What to build:**` paragraph, trimmed and joined across its
/// continuation lines. The task file remains the source; nothing is invented
/// when the field is absent or blank.
fn task_intent(path: &Path) -> Option<String> {
    let text = fs::read_to_string(path).ok()?;
    let mut lines = text.lines();
    while let Some(line) = lines.next() {
        let Some(rest) = line.trim().strip_prefix("**What to build:**") else {
            continue;
        };
        let mut parts = vec![rest.trim().to_owned()];
        for line in lines.by_ref() {
            let trimmed = line.trim();
            if trimmed.is_empty() || trimmed.starts_with("**") || trimmed.starts_with('#') {
                break;
            }
            parts.push(trimmed.to_owned());
        }
        let intent = parts.join(" ").trim().to_owned();
        return (!intent.is_empty()).then_some(intent);
    }
    None
}

fn synthesize_tasks(tasks: &[Task]) -> String {
    let mut markdown = String::from("# Tasks\n\n");
    if tasks.is_empty() {
        markdown.push_str("No tasks yet — the analyze step writes them.\n");
        return markdown;
    }
    for task in tasks {
        let check = if task.status.is_resolved() { "x" } else { " " };
        let mut meta = format!("      Status: {}", task.status);
        if !task.blocked_by.is_empty() {
            let blockers: Vec<String> = task
                .blocked_by
                .iter()
                .map(|number| format!("{number:02}"))
                .collect();
            meta.push_str(" · blocked by ");
            meta.push_str(&blockers.join(", "));
        }
        markdown.push_str(&format!(
            "- [{check}] {:02} {}\n{meta}\n",
            task.number, task.title
        ));
    }
    markdown
}
