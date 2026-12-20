//! Durable per-step evidence: what one attempt ran, how long it took, and what
//! it printed.
//!
//! The scheduler writes one markdown file per step and task under `steps/`,
//! named like the session record: `steps/<step>.md`, or
//! `steps/<step>-task-NN.md` for a per-task step. The newest attempt rewrites
//! the same file; earlier attempts remain in `run.md`, repairs and sessions.
//! Front matter carries the machine-readable facts and the body is a readable
//! receipt, with a gate's last 20 output lines under a fixed heading.

use std::fs;
use std::path::{Path, PathBuf};

use crate::artifact::{Document, FrontMatter};
use crate::{Error, Result};

/// The heading that introduces a gate's output in an evidence body.
pub const OUTPUT_HEADING: &str = "## Output (last 20 lines)";

/// The directory an issue folder keeps step evidence in.
pub const DIR: &str = "steps";

/// One step attempt's durable receipt, as written to `steps/`.
///
/// `output` is not front matter: it is the raw text after [`OUTPUT_HEADING`]
/// in the body, so it can span as many lines as the gate's tail needs.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct StepEvidence {
    /// The step id the attempt belongs to.
    pub step: String,
    /// The task number, for a per-task step.
    pub task: Option<u32>,
    /// The step's kind: `gate`, `harness`, `question`, `merge` or `cleanup`.
    pub kind: String,
    /// Which attempt this is, from 1.
    pub attempt: u32,
    /// The attempt's outcome word.
    pub outcome: String,
    /// When the attempt started, RFC 3339 UTC.
    pub started: String,
    /// When the attempt finished, RFC 3339 UTC; empty for a wait in progress.
    pub finished: String,
    /// How long the attempt actively ran, in milliseconds.
    pub duration_ms: u64,
    /// How long a question waited for a person, in milliseconds. Never part
    /// of `duration_ms`.
    pub waited_ms: Option<u64>,
    /// The gate's command, when this was a gate attempt.
    pub command: Option<String>,
    /// The gate's exit code, when it exited.
    pub exit_code: Option<i32>,
    /// The harness session id, when the attempt opened a session.
    pub session: Option<String>,
    /// The commit a merge landed, when this was a merge attempt.
    pub commit: Option<String>,
    /// The gate's last 20 output lines, kept verbatim.
    pub output: Option<String>,
}

impl StepEvidence {
    /// Where this step/task's evidence lives under `issue`.
    pub fn path(issue: &Path, step: &str, task: Option<u32>) -> PathBuf {
        let name = match task {
            Some(task) => format!("{step}-task-{task:02}.md"),
            None => format!("{step}.md"),
        };
        issue.join(DIR).join(name)
    }

    /// Read one evidence file for the store's scan.
    pub fn read(path: &Path) -> Result<Self> {
        let text = fs::read_to_string(path).map_err(|error| Error::io(path, error))?;
        Self::parse(&text).map_err(|error| error.at_path(path))
    }

    /// Parse the markdown evidence shape.
    ///
    /// The identity and outcome fields are required; timing fields default to
    /// empty/zero so a partial record still reads. A numeric field that is
    /// present but not a number is malformed.
    pub fn parse(text: &str) -> Result<Self> {
        let document = Document::parse(text)?;
        let front = &document.front;
        let required = |key: &str| -> Result<String> {
            front
                .get(key)
                .map(str::trim)
                .filter(|value| !value.is_empty())
                .map(str::to_owned)
                .ok_or_else(|| Error::malformed("step evidence", format!("missing `{key}:`")))
        };
        let optional = |key: &str| -> Option<String> {
            front
                .get(key)
                .map(str::trim)
                .filter(|value| !value.is_empty())
                .map(str::to_owned)
        };
        let step = required("step")?;
        let kind = required("kind")?;
        let attempt = required("attempt")?
            .parse::<u32>()
            .map_err(|_| Error::malformed("step evidence", "`attempt` is not a number"))?;
        let outcome = required("outcome")?;
        let task = optional("task")
            .map(|value| {
                value
                    .parse::<u32>()
                    .map_err(|_| Error::malformed("step evidence", "`task` is not a number"))
            })
            .transpose()?;
        let duration_ms = optional("duration_ms")
            .map(|value| {
                value
                    .parse::<u64>()
                    .map_err(|_| Error::malformed("step evidence", "`duration_ms` is not a number"))
            })
            .transpose()?
            .unwrap_or(0);
        let waited_ms = optional("waited_ms")
            .map(|value| {
                value
                    .parse::<u64>()
                    .map_err(|_| Error::malformed("step evidence", "`waited_ms` is not a number"))
            })
            .transpose()?;
        let exit_code = optional("exit_code")
            .map(|value| {
                value
                    .parse::<i32>()
                    .map_err(|_| Error::malformed("step evidence", "`exit_code` is not a number"))
            })
            .transpose()?;
        Ok(Self {
            step,
            task,
            kind,
            attempt,
            outcome,
            started: optional("started").unwrap_or_default(),
            finished: optional("finished").unwrap_or_default(),
            duration_ms,
            waited_ms,
            command: optional("command"),
            exit_code,
            session: optional("session"),
            commit: optional("commit"),
            output: output_from_body(&document.body),
        })
    }

    /// Write the evidence file atomically and return its path.
    ///
    /// The newest attempt replaces the previous file for the same step/task.
    pub(crate) fn write(&self, issue: &Path) -> Result<PathBuf> {
        let path = Self::path(issue, &self.step, self.task);
        let mut front = FrontMatter::new();
        front.set("step", self.step.clone());
        if let Some(task) = self.task {
            front.set("task", format!("{task:02}"));
        }
        front.set("kind", self.kind.clone());
        front.set("attempt", self.attempt.to_string());
        front.set("outcome", self.outcome.clone());
        front.set("started", self.started.clone());
        front.set("finished", self.finished.clone());
        front.set("duration_ms", self.duration_ms.to_string());
        if let Some(waited) = self.waited_ms {
            front.set("waited_ms", waited.to_string());
        }
        if let Some(command) = self
            .command
            .as_deref()
            .map(str::trim)
            .filter(|command| !command.is_empty())
        {
            front.set("command", command);
        }
        if let Some(exit) = self.exit_code {
            front.set("exit_code", exit.to_string());
        }
        if let Some(session) = self
            .session
            .as_deref()
            .map(str::trim)
            .filter(|session| !session.is_empty())
        {
            front.set("session", session);
        }
        if let Some(commit) = self
            .commit
            .as_deref()
            .map(str::trim)
            .filter(|commit| !commit.is_empty())
        {
            front.set("commit", commit);
        }

        let mut body = format!("# Step evidence: {}", self.step);
        if let Some(task) = self.task {
            body.push_str(&format!(" · task {task:02}"));
        }
        body.push_str(&format!("\n\nAttempt {} · {}", self.attempt, self.outcome));
        if self.duration_ms > 0 {
            body.push_str(&format!(" · {} ms", self.duration_ms));
        }
        if let Some(waited) = self.waited_ms {
            body.push_str(&format!(" · waited {waited} ms"));
        }
        body.push('\n');
        if let Some(command) = self.command.as_deref().map(str::trim) {
            if !command.is_empty() {
                body.push_str(&format!("\nCommand: {command}\n"));
            }
        }
        if let Some(exit) = self.exit_code {
            body.push_str(&format!("\nExit code: {exit}\n"));
        }
        if let Some(session) = self.session.as_deref().map(str::trim) {
            if !session.is_empty() {
                body.push_str(&format!("\nSession: {session}\n"));
            }
        }
        if let Some(commit) = self.commit.as_deref().map(str::trim) {
            if !commit.is_empty() {
                body.push_str(&format!("\nCommit: {commit}\n"));
            }
        }
        if let Some(output) = &self.output {
            body.push_str(&format!("\n{OUTPUT_HEADING}\n\n"));
            body.push_str(output);
            if !output.ends_with('\n') {
                body.push('\n');
            }
        }
        Document::new(front, body).write_atomic(&path)?;
        Ok(path)
    }
}

/// The raw output after the fixed heading, or `None` when the body has no
/// output section.
fn output_from_body(body: &str) -> Option<String> {
    let marker = format!("\n{OUTPUT_HEADING}\n");
    let (_, after) = body.split_once(&marker)?;
    let after = after.strip_prefix('\n').unwrap_or(after);
    Some(after.trim_end_matches(['\r', '\n']).to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::artifact::Document;
    use crate::test_support::TempDir;
    use std::fs;

    fn gate() -> StepEvidence {
        StepEvidence {
            step: "test".to_owned(),
            task: Some(1),
            kind: "gate".to_owned(),
            attempt: 1,
            outcome: "passed".to_owned(),
            started: "2026-12-20T22:21:10Z".to_owned(),
            finished: "2026-12-20T22:23:10Z".to_owned(),
            duration_ms: 120_000,
            waited_ms: None,
            command: Some("cargo test --locked".to_owned()),
            exit_code: Some(0),
            session: None,
            commit: None,
            output: Some("line 1\nline 2\n```\nline 4".to_owned()),
        }
    }

    #[test]
    fn gate_evidence_round_trips_through_markdown() {
        let dir = TempDir::new();
        let path = gate().write(dir.path()).expect("the evidence writes");

        assert_eq!(path, dir.path().join("steps/test-task-01.md"));
        let raw = fs::read_to_string(&path).expect("read raw");
        let document = Document::read(&path).expect("it parses as markdown");
        assert_eq!(document.front.get("step"), Some("test"));
        assert_eq!(document.front.get("task"), Some("01"));
        assert_eq!(document.front.get("kind"), Some("gate"));
        assert_eq!(document.front.get("attempt"), Some("1"));
        assert_eq!(document.front.get("outcome"), Some("passed"));
        assert_eq!(document.front.get("started"), Some("2026-12-20T22:21:10Z"));
        assert_eq!(document.front.get("finished"), Some("2026-12-20T22:23:10Z"));
        assert_eq!(document.front.get("duration_ms"), Some("120000"));
        assert_eq!(document.front.get("exit_code"), Some("0"));
        assert_eq!(document.front.get("command"), Some("cargo test --locked"));
        assert!(raw.contains(OUTPUT_HEADING), "{raw}");
        assert!(
            raw.contains("line 1\nline 2\n```\nline 4"),
            "the output is kept verbatim: {raw}"
        );

        let read = StepEvidence::read(&path).expect("read the evidence");
        assert_eq!(read, gate());
    }

    #[test]
    fn a_newer_attempt_rewrites_the_same_step_file() {
        let dir = TempDir::new();
        let first = StepEvidence {
            outcome: "failed".to_owned(),
            exit_code: Some(1),
            output: Some("old failure".to_owned()),
            ..gate()
        };
        let second = StepEvidence {
            attempt: 2,
            outcome: "passed".to_owned(),
            exit_code: Some(0),
            output: Some("new success".to_owned()),
            ..gate()
        };

        let first_path = first.write(dir.path()).expect("first writes");
        let second_path = second.write(dir.path()).expect("second writes");

        assert_eq!(first_path, second_path);
        let raw = fs::read_to_string(&second_path).expect("read raw");
        assert!(!raw.contains("old failure"), "{raw}");
        assert!(raw.contains("new success"), "{raw}");
        let read = StepEvidence::read(&second_path).expect("read the evidence");
        assert_eq!(read.attempt, 2);
        assert_eq!(read, second);
    }

    #[test]
    fn absent_fields_are_omitted_and_a_question_keeps_its_wait() {
        let dir = TempDir::new();
        let question = StepEvidence {
            step: "approve-plan".to_owned(),
            task: None,
            kind: "question".to_owned(),
            attempt: 1,
            outcome: "done".to_owned(),
            started: "2026-12-20T15:41:54Z".to_owned(),
            finished: "2026-12-20T22:13:18Z".to_owned(),
            duration_ms: 0,
            waited_ms: Some(23_484_000),
            command: None,
            exit_code: None,
            session: None,
            commit: None,
            output: None,
        };

        let path = question.write(dir.path()).expect("the evidence writes");
        assert_eq!(path, dir.path().join("steps/approve-plan.md"));
        let raw = fs::read_to_string(&path).expect("read raw");
        for absent in [
            "exit_code:",
            "command:",
            "session:",
            "commit:",
            OUTPUT_HEADING,
        ] {
            assert!(!raw.contains(absent), "{absent} must be omitted: {raw}");
        }
        assert!(raw.contains("waited_ms: 23484000"), "{raw}");

        let read = StepEvidence::read(&path).expect("read the evidence");
        assert_eq!(read, question);
        assert_eq!(read.output, None);
    }

    #[test]
    fn a_malformed_evidence_file_is_refused_with_its_reason() {
        let error = StepEvidence::parse("---\nstep: test\nkind: gate\n---\n# Evidence\n")
            .expect_err("an attempt is required");
        assert!(error.to_string().contains("attempt"), "{error}");

        let error = StepEvidence::parse(
            "---\nstep: test\nkind: gate\nattempt: 1\noutcome: passed\nduration_ms: soon\n---\n",
        )
        .expect_err("a duration must be a number");
        assert!(error.to_string().contains("duration_ms"), "{error}");
    }

    #[test]
    fn a_multiline_command_stays_on_one_front_matter_line() {
        let dir = TempDir::new();
        let evidence = StepEvidence {
            command: Some("cargo fmt --all\ncargo clippy".to_owned()),
            ..gate()
        };
        let path = evidence.write(dir.path()).expect("writes");
        let raw = fs::read_to_string(&path).expect("read raw");
        assert_eq!(
            raw.lines()
                .filter(|line| line.starts_with("command:"))
                .count(),
            1,
            "{raw}"
        );
        assert!(
            raw.lines()
                .any(|line| line == "command: cargo fmt --all cargo clippy"),
            "{raw}"
        );
    }
}
