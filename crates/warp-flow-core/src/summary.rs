//! The deterministic closing report (K11, revised).
//!
//! A `summary` step writes `summary.md` from what the issue folder already
//! records: the spec's title and risk, the task files and their merged
//! commits, each gate's latest evidence, the review verdicts, the repairs and
//! questions, and the run log's attempt counts. It is never a model call: the
//! same issue folder produces the same bytes, so a person can trust the
//! report while the task branches it describes still exist.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::fs;
use std::path::Path;

use crate::Result;
use crate::artifact::{Document, Issue};
use crate::evidence::StepEvidence;
use crate::graph::{StepKind, Trigger, Workflow};
use crate::run::steps::artifact_name_for;
use crate::worktree::Repo;

/// The issue's title: `spec.md`'s front-matter `title:`, else its first
/// `# ` heading, else the folder name.
///
/// The title is the run's identity and it is data, so it has one schema rather
/// than "whatever heading the body opens with": a brief that starts
/// `# Implementation plan` must not rename its run. This is the same resolver
/// [`crate::prepare`] uses, so the run screen, `run.md` and the closing report
/// name the issue with one title. A malformed front matter has no keys to
/// read, so the body's heading is all that is left; a blank `title:` is no
/// title, not an empty one.
pub(crate) fn spec_title(issue: &Path) -> String {
    let spec = fs::read_to_string(issue.join("spec.md")).unwrap_or_default();
    let document = Document::parse(&spec).ok();
    let titled = document
        .as_ref()
        .and_then(|document| document.front.get("title"))
        .map(str::trim)
        .filter(|title| !title.is_empty());
    if let Some(title) = titled {
        return title.to_owned();
    }
    let body = document.map_or(spec, |document| document.body);
    body.lines()
        .find_map(|line| {
            line.strip_prefix("# ")
                .map(str::trim)
                .filter(|heading| !heading.is_empty())
                .map(str::to_owned)
        })
        .unwrap_or_else(|| {
            issue
                .file_name()
                .map(|name| name.to_string_lossy().into_owned())
                .filter(|name| !name.is_empty())
                .unwrap_or_else(|| issue.display().to_string())
        })
}

/// Render the closing report for `issue` into its markdown text.
pub(crate) fn render(issue: &Path, workflow: &Workflow, repo: Option<&Repo>) -> Result<String> {
    let issue_name = issue.file_name().map_or_else(
        || issue.display().to_string(),
        |name| name.to_string_lossy().into_owned(),
    );
    let document = fs::read_to_string(issue.join("spec.md"))
        .ok()
        .and_then(|text| Document::parse(&text).ok());
    let title = spec_title(issue);
    let risk = document.as_ref().and_then(|document| {
        document
            .body
            .lines()
            .map(str::trim)
            .find_map(|line| {
                line.strip_prefix("**Risk:**")
                    .map(str::trim)
                    .filter(|line| !line.is_empty())
            })
            .map(str::to_owned)
    });

    let tasks = Issue::open(issue)?.tasks().to_vec();
    let mut out = String::new();
    let _ = writeln!(out, "# Summary — {title}");
    let _ = writeln!(out);
    let _ = writeln!(out, "**Issue:** `{issue_name}`  ");
    let _ = writeln!(
        out,
        "**Workflow:** `{}` revision {}",
        workflow.name, workflow.revision
    );
    if let Some(risk) = risk {
        let _ = writeln!(out, "**Risk:** {risk}");
    }
    let _ = writeln!(out);
    let _ = writeln!(out, "## Tasks");
    let _ = writeln!(out);
    if tasks.is_empty() {
        let _ = writeln!(out, "No task files were recorded.");
    } else {
        let _ = writeln!(out, "| # | Task | Status | Merged | Branch |");
        let _ = writeln!(out, "| --- | --- | --- | --- | --- |");
        for task in &tasks {
            let _ = writeln!(
                out,
                "| {:02} | {} | {} | {} | {} |",
                task.number,
                cell(&task.title),
                task.status.as_str(),
                commit_cell(task.merged.as_deref()),
                task.branch
                    .as_deref()
                    .map(code)
                    .unwrap_or_else(|| "—".to_owned()),
            );
        }
    }
    let skipped: Vec<&crate::artifact::Task> =
        tasks.iter().filter(|task| task.is_skipped()).collect();
    if !skipped.is_empty() {
        let _ = writeln!(out);
        let _ = writeln!(out, "## Skipped");
        let _ = writeln!(out);
        let _ = writeln!(out, "| # | Task | Reason |");
        let _ = writeln!(out, "| --- | --- | --- |");
        for task in skipped {
            let reason = task
                .skipped
                .as_deref()
                .map(cell)
                .unwrap_or_else(|| "—".to_owned());
            let _ = writeln!(
                out,
                "| {:02} | {} | {reason} |",
                task.number,
                cell(&task.title)
            );
        }
    }

    if let Some(repo) = repo {
        let mut files: BTreeMap<String, (usize, usize, BTreeSet<u32>, bool)> = BTreeMap::new();
        for task in &tasks {
            if !task.status.is_resolved() || task.merged.is_none() {
                continue;
            }
            if let Ok(diff) = crate::diff::task_diff(repo, task) {
                for file in diff.files {
                    let entry = files
                        .entry(file.path)
                        .or_insert((0, 0, BTreeSet::new(), false));
                    entry.0 += file.added;
                    entry.1 += file.removed;
                    entry.2.insert(task.number);
                    entry.3 |= file.binary;
                }
            }
        }
        if !files.is_empty() {
            let _ = writeln!(out);
            let _ = writeln!(out, "## Files changed");
            let _ = writeln!(out);
            let _ = writeln!(out, "| File | Added | Removed | Tasks |");
            let _ = writeln!(out, "| --- | ---: | ---: | --- |");
            for (path, (added, removed, tasks, binary)) in files {
                let (added, removed) = if binary {
                    ("binary".to_owned(), "binary".to_owned())
                } else {
                    (added.to_string(), removed.to_string())
                };
                let task_list = tasks
                    .iter()
                    .map(|number| format!("{number:02}"))
                    .collect::<Vec<_>>()
                    .join(", ");
                let _ = writeln!(
                    out,
                    "| {} | {added} | {removed} | {task_list} |",
                    cell(&path)
                );
            }
        }
    }

    // Gate evidence: the newest attempt of every gate step, in folder order.
    let mut gates: Vec<StepEvidence> = Vec::new();
    for path in files_in(&issue.join(crate::evidence::DIR)) {
        if let Ok(evidence) = StepEvidence::read(&path)
            && evidence.kind == "gate"
        {
            gates.push(evidence);
        }
    }
    let _ = writeln!(out);
    let _ = writeln!(out, "## Gates");
    let _ = writeln!(out);
    if gates.is_empty() {
        let _ = writeln!(out, "No gate evidence was recorded.");
    } else {
        let _ = writeln!(
            out,
            "| Step | Task | Attempt | Outcome | Exit | Duration (ms) | Command |"
        );
        let _ = writeln!(out, "| --- | --- | ---: | --- | ---: | ---: | --- |");
        for gate in gates {
            let task = gate
                .task
                .map(|number| format!("{number:02}"))
                .unwrap_or_else(|| "—".to_owned());
            let exit = gate
                .exit_code
                .map(|code| code.to_string())
                .unwrap_or_else(|| "—".to_owned());
            let command = gate
                .command
                .as_deref()
                .map(|command| code(&command.replace('\n', " ; ")))
                .unwrap_or_else(|| "—".to_owned());
            let _ = writeln!(
                out,
                "| {} | {task} | {} | {} | {exit} | {} | {command} |",
                gate.step, gate.attempt, gate.outcome, gate.duration_ms
            );
        }
    }

    let reviews = review_rows(issue, workflow, &tasks);
    let _ = writeln!(out);
    let _ = writeln!(out, "## Reviews");
    let _ = writeln!(out);
    if reviews.is_empty() {
        let _ = writeln!(out, "No review artifacts were recorded.");
    } else {
        let _ = writeln!(out, "| Artifact | Verdict |");
        let _ = writeln!(out, "| --- | --- |");
        for (name, values) in &reviews {
            let _ = writeln!(
                out,
                "| {} | {} |",
                code(name),
                cell(values.first().map(String::as_str).unwrap_or("—"))
            );
        }
    }

    let repairs = front_matter_rows(
        &issue.join("repairs"),
        "",
        &["step", "task", "attempt", "outcome"],
    );
    let _ = writeln!(out);
    let _ = writeln!(out, "## Repairs");
    let _ = writeln!(out);
    if repairs.is_empty() {
        let _ = writeln!(out, "No repairs were recorded.");
    } else {
        let _ = writeln!(out, "| Artifact | Step | Task | Attempt | Outcome |");
        let _ = writeln!(out, "| --- | --- | --- | ---: | --- |");
        for (name, values) in &repairs {
            let get = |index: usize| {
                values
                    .get(index)
                    .cloned()
                    .filter(|value| !value.is_empty())
                    .unwrap_or_else(|| "—".to_owned())
            };
            let _ = writeln!(
                out,
                "| {} | {} | {} | {} | {} |",
                code(&format!("repairs/{name}")),
                cell(&get(0)),
                cell(&get(1)),
                cell(&get(2)),
                cell(&get(3))
            );
        }
    }

    let questions = front_matter_rows(
        &issue.join("questions"),
        "",
        &["asked_by", "state", "answer"],
    );
    let _ = writeln!(out);
    let _ = writeln!(out, "## Questions");
    let _ = writeln!(out);
    if questions.is_empty() {
        let _ = writeln!(out, "No questions were recorded.");
    } else {
        let _ = writeln!(out, "| Artifact | Asked by | State | Answer |");
        let _ = writeln!(out, "| --- | --- | --- | --- |");
        for (name, values) in &questions {
            let get = |index: usize| {
                values
                    .get(index)
                    .cloned()
                    .filter(|value| !value.is_empty())
                    .unwrap_or_else(|| "—".to_owned())
            };
            let _ = writeln!(
                out,
                "| {} | {} | {} | {} |",
                code(&format!("questions/{name}")),
                cell(&get(0)),
                cell(&get(1)),
                cell(&get(2))
            );
        }
    }

    let rows = log_rows(issue);
    let _ = writeln!(out);
    let _ = writeln!(out, "## Attempts");
    let _ = writeln!(out);
    if rows.is_empty() {
        let _ = writeln!(out, "No run log rows were recorded.");
    } else {
        let _ = writeln!(out, "| Step | Task | Attempts | Outcomes |");
        let _ = writeln!(out, "| --- | --- | ---: | --- |");
        let mut grouped: Vec<((String, Option<u32>), u32, Vec<String>)> = Vec::new();
        for row in &rows {
            let key = (row.step.clone(), row.task);
            let spent = u32::from(counts_as_attempt(workflow, row));
            if let Some(entry) = grouped.iter_mut().find(|(existing, _, _)| *existing == key) {
                entry.1 += spent;
                if !entry.2.contains(&row.outcome) {
                    entry.2.push(row.outcome.clone());
                }
            } else {
                grouped.push((key, spent, vec![row.outcome.clone()]));
            }
        }
        for ((step, task), attempts, outcomes) in grouped {
            let task = task
                .map(|number| format!("{number:02}"))
                .unwrap_or_else(|| "—".to_owned());
            let _ = writeln!(
                out,
                "| {} | {task} | {attempts} | {} |",
                cell(&step),
                outcomes.join(", ")
            );
        }
    }

    let mut open: Vec<String> = Vec::new();
    for task in tasks
        .iter()
        .filter(|task| !task.status.is_resolved() && !task.is_skipped())
    {
        open.push(format!(
            "task {:02} is still {}",
            task.number,
            task.status.as_str()
        ));
    }
    for (name, values) in &questions {
        let state = values.get(1).map(String::as_str).unwrap_or_default();
        if state != "consumed" && state != "answered" {
            open.push(format!("question `{name}` is {state}"));
        }
    }
    for (name, values) in &reviews {
        if values.first().map(String::as_str) != Some("ready") {
            open.push(format!(
                "review `{name}` verdict is `{}`",
                values.first().map(String::as_str).unwrap_or("missing")
            ));
        }
    }
    let _ = writeln!(out);
    let _ = writeln!(out, "## Open items");
    let _ = writeln!(out);
    if open.is_empty() {
        let _ = writeln!(out, "None.");
    } else {
        for item in open {
            let _ = writeln!(out, "- {item}");
        }
    }

    Ok(out)
}

/// Markdown table cell text: no pipe or line break can break the table.
fn cell(text: &str) -> String {
    text.chars()
        .map(|character| match character {
            '|' => '∣',
            '\n' | '\r' => ' ',
            other => other,
        })
        .collect::<String>()
        .trim()
        .to_owned()
}

fn code(text: &str) -> String {
    if text.contains('`') {
        cell(text)
    } else {
        format!("`{text}`")
    }
}

fn commit_cell(value: Option<&str>) -> String {
    value
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(|value| {
            let short: String = value.chars().take(8).collect();
            format!("`{short}`")
        })
        .unwrap_or_else(|| "—".to_owned())
}

fn files_in(dir: &Path) -> Vec<std::path::PathBuf> {
    let mut paths: Vec<std::path::PathBuf> = match fs::read_dir(dir) {
        Ok(entries) => entries
            .filter_map(|entry| entry.ok())
            .map(|entry| entry.path())
            .filter(|path| path.extension().and_then(|extension| extension.to_str()) == Some("md"))
            .collect(),
        Err(_) => Vec::new(),
    };
    paths.sort();
    paths
}

/// The review artifacts the flow actually produces, with their `verdict`.
///
/// Reads the pinned `<issue>/workflow.toml` when it is readable (falling back
/// to `workflow`), finds enabled review steps — those with a `verdict_changes`
/// edge or `skill = "review"` — and resolves their `produces` paths per task
/// through the same naming rule the engine prompts with. Matching canonical
/// paths means `produces = "quality.md"` is found and an unrelated
/// `review-notes.md` never lands in Reviews or Open items. When the graph names
/// no review artifact, the legacy `review*.md` prefix lookup is kept for old
/// records. Only artifacts that exist on disk are listed.
fn review_rows(
    issue: &Path,
    workflow: &Workflow,
    tasks: &[crate::artifact::Task],
) -> Vec<(String, Vec<String>)> {
    let pinned = Workflow::read(issue.join("workflow.toml")).ok();
    let graph = pinned.as_ref().unwrap_or(workflow);
    let mut names: BTreeSet<String> = BTreeSet::new();
    for step in graph.enabled_steps() {
        if step.produces.is_none() {
            continue;
        }
        let is_review = step.skill.as_deref() == Some("review")
            || step
                .edges
                .iter()
                .any(|edge| edge.when == Trigger::VerdictChanges);
        if !is_review {
            continue;
        }
        if step.per_task {
            for task in tasks {
                if let Some(name) = artifact_name_for(step, Some(task.number)) {
                    names.insert(name.replace('\\', "/"));
                }
            }
        } else if let Some(name) = artifact_name_for(step, None) {
            names.insert(name.replace('\\', "/"));
        }
    }
    if names.is_empty() {
        return front_matter_rows(issue, "review", &["verdict"]);
    }
    let mut rows = Vec::new();
    for name in names {
        let path = issue.join(&name);
        if !path.is_file() {
            continue;
        }
        let Ok(document) = Document::read(&path) else {
            rows.push((name, vec!["(unreadable)".to_owned()]));
            continue;
        };
        let values = vec![
            document
                .front
                .get("verdict")
                .map(|value| value.trim().to_owned())
                .unwrap_or_default(),
        ];
        rows.push((name, values));
    }
    rows
}

/// Whether a log row is a spent attempt, mirroring the engine's replay rule
/// (`counts_as_attempt` in `run/graph.rs`) plus the non-attempt markers:
/// `skipped` (attempt 0), a question's `waiting` ask (replaced by its answer
/// row), `held`, and `sent-back` rows.
fn counts_as_attempt(workflow: &Workflow, row: &LogRow) -> bool {
    if row.attempt == 0 || row.outcome == "skipped" || row.outcome == "held" {
        return false;
    }
    if row.outcome.starts_with("sent-back") || row.step.starts_with("sent-back:") {
        return false;
    }
    if row.outcome == "waiting"
        && workflow
            .step(&row.step)
            .is_some_and(|step| step.kind == StepKind::Question)
    {
        return false;
    }
    true
}

/// Read every `prefix*.md` file in `dir` and return the named front-matter
/// values, in file order.
fn front_matter_rows(dir: &Path, prefix: &str, keys: &[&str]) -> Vec<(String, Vec<String>)> {
    let mut rows = Vec::new();
    for path in files_in(dir) {
        let Some(name) = path.file_name().and_then(|name| name.to_str()) else {
            continue;
        };
        if !name.starts_with(prefix) {
            continue;
        }
        let Ok(document) = Document::read(&path) else {
            rows.push((name.to_owned(), vec!["(unreadable)".to_owned()]));
            continue;
        };
        let values = keys
            .iter()
            .map(|key| {
                document
                    .front
                    .get(key)
                    .map(str::trim)
                    .unwrap_or_default()
                    .to_owned()
            })
            .collect();
        rows.push((name.to_owned(), values));
    }
    rows
}

struct LogRow {
    step: String,
    task: Option<u32>,
    attempt: u32,
    outcome: String,
}

fn log_rows(issue: &Path) -> Vec<LogRow> {
    let Ok(text) = fs::read_to_string(issue.join("run.md")) else {
        return Vec::new();
    };
    let mut rows = Vec::new();
    for line in text.lines() {
        let trimmed = line.trim();
        let Some(inner) = trimmed
            .strip_prefix('|')
            .and_then(|line| line.strip_suffix('|'))
        else {
            continue;
        };
        let cells: Vec<&str> = inner.split('|').map(str::trim).collect();
        if cells.len() != 5 || cells[0].is_empty() || cells[0] == "Step" {
            continue;
        }
        if cells[0].chars().all(|character| character == '-') {
            continue;
        }
        let task = match cells[1] {
            "-" | "" => None,
            value => match value.parse::<u32>() {
                Ok(number) => Some(number),
                Err(_) => continue,
            },
        };
        rows.push(LogRow {
            step: cells[0].to_owned(),
            task,
            attempt: cells[2].parse::<u32>().unwrap_or(1),
            outcome: cells[3].to_owned(),
        });
    }
    rows
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::graph::Workflow;
    use crate::test_support::TempDir;

    const WORKFLOW: &str = r#"
schema = 3
name = "implement"
revision = 5
max_parallel = 2

[[step]]
id = "summary"
kind = "summary"
enabled = true
produces = "summary.md"
per_task = false
push = false
"#;

    #[test]
    fn the_report_is_deterministic_and_covers_the_run_record() {
        let dir = TempDir::new();
        let issue = dir.path().join("demo-issue");
        fs::create_dir_all(issue.join("issues")).unwrap();
        fs::create_dir_all(issue.join("steps")).unwrap();
        fs::create_dir_all(issue.join("repairs")).unwrap();
        fs::create_dir_all(issue.join("questions")).unwrap();
        fs::write(
            issue.join("spec.md"),
            "# Ship the thing\n\n**Risk:** medium — tests catch it.\n",
        )
        .unwrap();
        fs::write(
            issue.join("issues/01-first.md"),
            "# 01: First task\n\n**Status:** resolved\n**Category:** enhancement\n**Blocked by:** None\n**Branch:** agent/01-first\n**Merged:** 1234567890abcdef\n\n## What to build\n\nDo it.\n",
        )
        .unwrap();
        fs::write(
            issue.join("steps/version-task-01.md"),
            "---\nstep: version\nkind: gate\ntask: 01\nattempt: 2\noutcome: passed\nstarted: x\nfinished: y\nduration_ms: 12\nexit_code: 0\ncommand: python3 scripts/version.py check\n---\n\n# Step evidence\n",
        )
        .unwrap();
        fs::write(
            issue.join("review-01.md"),
            "---\nverdict: ready\n---\n\n# Review\n\nNo findings.\n",
        )
        .unwrap();
        fs::write(
            issue.join("repairs/01.md"),
            "---\nstep: version\ntask: 01\nattempt: 1\nof: 3\noutcome: failed\nat: x\n---\n\n# Repair\n\nbroken\n",
        )
        .unwrap();
        fs::write(
            issue.join("questions/01.md"),
            "---\nkind: approve\nasked_by: approve-plan\nstate: consumed\nanswer: yes\n---\n\n# Question\n",
        )
        .unwrap();
        fs::write(
            issue.join("run.md"),
            "---\nissue: demo-issue\nworkflow: implement\nrevision: 5\n---\n\n# Run\n\n## Log\n\n| Step | Task | Attempt | Outcome | At |\n| --- | --- | --- | --- | --- |\n| summary | - | 0 | skipped | x |\n| analyze | - | 1 | done | x |\n| version | 01 | 1 | failed | x |\n| version | 01 | 2 | passed | x |\n",
        )
        .unwrap();
        let workflow = Workflow::parse(WORKFLOW).expect("workflow parses");
        let first = render(&issue, &workflow, None).expect("renders");
        let second = render(&issue, &workflow, None).expect("renders again");
        assert_eq!(first, second, "the same issue folder yields the same bytes");
        assert!(first.contains("# Summary — Ship the thing"), "{first}");
        assert!(first.contains("**Risk:** medium"), "{first}");
        assert!(
            first.contains("| 01 | First task | resolved | `12345678` | `agent/01-first` |"),
            "{first}"
        );
        assert!(
            first.contains(
                "| version | 01 | 2 | passed | 0 | 12 | `python3 scripts/version.py check` |"
            ),
            "{first}"
        );
        assert!(first.contains("| `review-01.md` | ready |"), "{first}");
        assert!(
            first.contains("| `repairs/01.md` | version | 01 | 1 | failed |"),
            "{first}"
        );
        assert!(
            first.contains("None."),
            "all questions consumed and review ready: {first}"
        );
    }

    /// EN-06: the summary's title is the run's title. `prepare` resolves
    /// `spec.md`'s front-matter `title:` first, then the first `# ` heading,
    /// then the folder; the closing report uses the same resolver.
    #[test]
    fn the_summary_title_prefers_front_matter_over_the_body_heading() {
        let dir = TempDir::new();
        let issue = dir.path().join("demo-issue");
        fs::create_dir_all(issue.join("issues")).unwrap();
        fs::write(
            issue.join("spec.md"),
            "---\ntitle: Real title\nstatus: ready-for-agent\n---\n\n\
             # Implementation plan\n\nBody.\n",
        )
        .unwrap();
        let workflow = Workflow::parse(WORKFLOW).expect("workflow parses");
        let text = render(&issue, &workflow, None).expect("renders");
        assert!(text.contains("# Summary — Real title"), "{text}");
        assert!(
            !text.contains("# Summary — Implementation plan"),
            "the body heading must not rename the run: {text}"
        );
    }

    #[test]
    fn the_summary_title_falls_back_to_the_heading_then_the_folder() {
        let dir = TempDir::new();
        let titled = dir.path().join("headed");
        fs::create_dir_all(&titled).unwrap();
        fs::write(titled.join("spec.md"), "# Ship the thing\n\nBody.\n").unwrap();
        let workflow = Workflow::parse(WORKFLOW).expect("workflow parses");
        assert!(
            render(&titled, &workflow, None)
                .expect("renders")
                .contains("# Summary — Ship the thing")
        );

        let untitled = dir.path().join("folder-title");
        fs::create_dir_all(&untitled).unwrap();
        fs::write(untitled.join("spec.md"), "Just prose, no heading.\n").unwrap();
        assert!(
            render(&untitled, &workflow, None)
                .expect("renders")
                .contains("# Summary — folder-title")
        );
    }

    #[test]
    fn reviews_match_canonical_workflow_produces_and_ignore_review_prefix_noise() {
        let dir = TempDir::new();
        let issue = dir.path().join("demo-issue");
        fs::create_dir_all(issue.join("issues")).expect("issues dir");
        fs::write(issue.join("spec.md"), "# Title\n").expect("spec");
        fs::write(
            issue.join("issues/01-first.md"),
            "# 01: First task\n\n**Status:** ready-for-agent\n**Category:** feature\n\
             **Blocked by:** None\n\n## What to build\n\nDo it.\n",
        )
        .expect("task file");
        let toml = r#"
schema = 3
name = "implement"
revision = 3

[[step]]
id = "code"
kind = "harness"
skill = "code"

[[step]]
id = "review"
kind = "harness"
skill = "review"
produces = "quality.md"
depends_on = ["code"]
edges = [{ to = "code", when = "verdict_changes" }]

[[step]]
id = "deep"
kind = "harness"
skill = "review"
per_task = true
produces = "reviews/deep.md"
depends_on = ["code"]
"#;
        fs::write(issue.join("workflow.toml"), toml).expect("pinned workflow");
        fs::write(
            issue.join("quality.md"),
            "---\nverdict: changes\n---\n\n# Review\n",
        )
        .expect("quality.md");
        fs::create_dir_all(issue.join("reviews")).expect("reviews dir");
        fs::write(
            issue.join("reviews/deep-01.md"),
            "---\nverdict: ready\n---\n\n# Deep\n",
        )
        .expect("deep review");
        fs::write(
            issue.join("review-notes.md"),
            "---\nverdict: not-a-verdict\n---\n\nNotes.\n",
        )
        .expect("review notes");
        fs::write(
            issue.join("review-99.md"),
            "---\nverdict: ready\n---\n\nUnrelated.\n",
        )
        .expect("review 99");

        let workflow = Workflow::parse(toml).expect("workflow parses");
        let text = render(&issue, &workflow, None).expect("renders");

        assert!(text.contains("| `quality.md` | changes |"), "{text}");
        assert!(
            text.contains("| `reviews/deep-01.md` | ready |"),
            "per-task canonical path is found: {text}"
        );
        assert!(!text.contains("review-notes"), "{text}");
        assert!(!text.contains("review-99"), "{text}");
        assert!(
            text.contains("- review `quality.md` verdict is `changes`"),
            "Open items checks canonical review verdict: {text}"
        );
    }

    #[test]
    fn attempts_count_only_real_attempts_not_skips_waits_held_or_sent_back() {
        let dir = TempDir::new();
        let issue = dir.path().join("demo-issue");
        fs::create_dir_all(&issue).expect("issue dir");
        fs::write(issue.join("spec.md"), "# Title\n").expect("spec");
        let toml = r#"
schema = 3
name = "implement"
revision = 1

[[step]]
id = "code"
kind = "harness"
skill = "code"

[[step]]
id = "approve-plan"
kind = "question"
ask = "approve"
depends_on = ["code"]

[[step]]
id = "approve-result"
kind = "question"
ask = "approve"
depends_on = ["approve-plan"]
"#;
        fs::write(
            issue.join("run.md"),
            "---\nissue: demo\n---\n\n| Step | Task | Attempt | Outcome | At |\n\
             | --- | --- | --- | --- | --- |\n\
             | approve-plan | - | 1 | waiting | x |\n\
             | approve-plan | - | 1 | done | x |\n\
             | approve-result | - | 1 | waiting | x |\n\
             | approve-result | - | 1 | held | x |\n\
             | off-step | - | 0 | skipped | x |\n\
             | code | 01 | 1 | done | x |\n\
             | code | 01 | 1 | sent-back:analyze:verdict_changes | x |\n\
             | sent-back:code | 01 | 1 | sent-back:code | x |\n",
        )
        .expect("run.md");
        let workflow = Workflow::parse(toml).expect("workflow parses");
        let text = render(&issue, &workflow, None).expect("renders");

        assert!(
            text.contains("| approve-plan | — | 1 | waiting, done |"),
            "{text}"
        );
        assert!(
            text.contains("| approve-result | — | 0 | waiting, held |"),
            "{text}"
        );
        assert!(text.contains("| off-step | — | 0 | skipped |"), "{text}");
        assert!(
            text.contains("| code | 01 | 1 | done, sent-back:analyze:verdict_changes |"),
            "{text}"
        );
        assert!(
            text.contains("| sent-back:code | 01 | 0 | sent-back:code |"),
            "{text}"
        );
    }

    #[test]
    fn rerun_summary_after_cleanup_has_identical_files_changed_per_task() {
        use std::process::Command;

        fn git(dir: &Path, args: &[&str]) -> String {
            let output = Command::new("git")
                .args(args)
                .current_dir(dir)
                .env("GIT_TERMINAL_PROMPT", "0")
                .output()
                .expect("git runs");
            assert!(
                output.status.success(),
                "git {args:?} failed: {}",
                String::from_utf8_lossy(&output.stderr)
            );
            String::from_utf8_lossy(&output.stdout).into_owned()
        }

        let dir = TempDir::new();
        let root = dir.path().join("repo");
        fs::create_dir(&root).expect("root");
        git(&root, &["init", "--initial-branch=main", "--quiet"]);
        git(&root, &["config", "user.email", "engine@example.com"]);
        git(&root, &["config", "user.name", "Engine"]);
        git(&root, &["config", "commit.gpgsign", "false"]);
        fs::write(root.join("README.md"), "base\n").expect("readme");
        git(&root, &["add", "README.md"]);
        git(&root, &["commit", "--quiet", "-m", "init"]);
        let base = git(&root, &["rev-parse", "HEAD"]).trim().to_owned();

        git(&root, &["checkout", "-q", "-b", "agent/01-alpha"]);
        fs::create_dir_all(root.join("src")).expect("src dir");
        fs::write(root.join("src/alpha.rs"), "alpha\n").expect("alpha");
        git(&root, &["add", "src/alpha.rs"]);
        git(&root, &["commit", "--quiet", "-m", "alpha work"]);
        git(&root, &["checkout", "-q", "main"]);
        git(&root, &["merge", "--squash", "--quiet", "agent/01-alpha"]);
        git(
            &root,
            &["commit", "--quiet", "-m", "flow: merge task 01 (alpha)"],
        );
        let merged1 = git(&root, &["rev-parse", "HEAD"]).trim().to_owned();

        git(&root, &["checkout", "-q", "-b", "agent/02-beta"]);
        fs::write(root.join("src/beta.rs"), "beta\n").expect("beta");
        git(&root, &["add", "src/beta.rs"]);
        git(&root, &["commit", "--quiet", "-m", "beta work"]);
        git(&root, &["checkout", "-q", "main"]);
        git(&root, &["merge", "--squash", "--quiet", "agent/02-beta"]);
        git(
            &root,
            &["commit", "--quiet", "-m", "flow: merge task 02 (beta)"],
        );
        let merged2 = git(&root, &["rev-parse", "HEAD"]).trim().to_owned();

        let issue = root.join(".scratch/demo");
        fs::create_dir_all(issue.join("issues")).expect("issue dir");
        fs::write(issue.join("spec.md"), "# Demo\n").expect("spec");
        fs::write(
            issue.join("issues/01-first.md"),
            format!(
                "# 01: First\n\n**Status:** resolved\n**Category:** feature\n**Blocked by:** None\n\
                 **Branch:** agent/01-alpha\n**Base:** {base}\n**Merged:** {merged1}\n\n\
                 ## What to build\n\nAlpha.\n"
            ),
        )
        .expect("task 1");
        fs::write(
            issue.join("issues/02-second.md"),
            format!(
                "# 02: Second\n\n**Status:** resolved\n**Category:** feature\n**Blocked by:** None\n\
                 **Branch:** agent/02-beta\n**Base:** {base}\n**Merged:** {merged2}\n\n\
                 ## What to build\n\nBeta.\n"
            ),
        )
        .expect("task 2");
        let workflow = Workflow::parse(WORKFLOW).expect("workflow parses");
        let repo = Repo::open(&root).expect("repo opens");

        let before = render(&issue, &workflow, Some(&repo)).expect("render before cleanup");
        git(&root, &["branch", "-D", "agent/01-alpha"]);
        git(&root, &["branch", "-D", "agent/02-beta"]);
        git(&root, &["reflog", "expire", "--expire=now", "--all"]);
        git(&root, &["gc", "--prune=now", "--quiet"]);
        let after = render(&issue, &workflow, Some(&repo)).expect("render after cleanup");

        assert_eq!(before, after, "branch deletion never changes summary bytes");
        assert!(after.contains("| src/alpha.rs | 1 | 0 | 01 |"), "{after}");
        assert!(after.contains("| src/beta.rs | 1 | 0 | 02 |"), "{after}");
        assert!(!after.contains("| 01, 02 |"), "{after}");
    }
}
