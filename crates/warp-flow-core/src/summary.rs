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
use crate::graph::Workflow;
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

    let reviews = front_matter_rows(issue, "review", &["verdict"]);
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
            if let Some(entry) = grouped.iter_mut().find(|(existing, _, _)| *existing == key) {
                entry.1 += 1;
                if !entry.2.contains(&row.outcome) {
                    entry.2.push(row.outcome.clone());
                }
            } else {
                grouped.push((key, 1, vec![row.outcome.clone()]));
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
}
