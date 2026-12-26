//! Durable per-step evidence: what one attempt ran, how long it took, and what
//! it printed.
//!
//! The scheduler writes one markdown file per step and task under `steps/`,
//! named like the session record: `steps/<step>.md`, or
//! `steps/<step>-task-NN.md` for a per-task step. The newest attempt rewrites
//! the same file; every attempt's own copy is kept under `attempts/` as
//! `attempts/<step>[-task-NN]-a<attempt>.md`. Front matter carries the
//! machine-readable facts and the body is a readable receipt, with a gate's
//! last 20 output lines under a fixed heading.

use std::fs;
use std::path::{Path, PathBuf};

use crate::artifact::{Document, FrontMatter};
use crate::{Error, Result};

/// The heading that introduces a gate's output in an evidence body.
pub const OUTPUT_HEADING: &str = "## Output (last 20 lines)";

/// The directory an issue folder keeps step evidence in.
pub const DIR: &str = "steps";

/// The directory an issue folder keeps every attempt's own copies in.
///
/// `steps/`, `sessions/` and a step's produced artifact keep describing the
/// newest attempt; the files here are the per-attempt history that a later
/// review, an audit or a re-run can read without the harness's own database.
pub const ATTEMPTS_DIR: &str = "attempts";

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
    /// The harness agent the attempt actually ran as, when it ran as a named
    /// agent.
    pub agent: Option<String>,
    /// The agent the step asked for when the attempt fell back to the harness
    /// default.
    pub agent_requested: Option<String>,
    /// Why the attempt fell back to the harness default, as a short word.
    pub agent_fallback: Option<String>,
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

    /// Where this attempt's own copy lives under `issue`.
    pub fn attempt_path(issue: &Path, step: &str, task: Option<u32>, attempt: u32) -> PathBuf {
        let name = match task {
            Some(task) => format!("{step}-task-{task:02}"),
            None => step.to_owned(),
        };
        issue
            .join(ATTEMPTS_DIR)
            .join(format!("{name}-a{attempt}.md"))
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
            agent: optional("agent"),
            agent_requested: optional("agent_requested"),
            agent_fallback: optional("agent_fallback"),
            commit: optional("commit"),
            output: output_from_body(&document.body),
        })
    }

    /// Write the evidence file atomically and return its path.
    ///
    /// The newest attempt replaces the previous file for the same step/task,
    /// and the same bytes are kept as this attempt's copy under `attempts/`,
    /// numbered by the attempt's place in this step/task's history.
    pub fn write(&self, issue: &Path) -> Result<PathBuf> {
        let history = attempt_high_water(issue, &self.step, self.task) + 1;
        self.write_attempt(issue, history)
    }

    /// Write the evidence and its `attempts/` copy under an explicit history
    /// number.
    ///
    /// The engine passes the number it computed for the whole attempt, so the
    /// step evidence, session record and produced artifact of one attempt all
    /// carry the same suffix even when the engine's own attempt number resets
    /// after a send-back.
    pub fn write_attempt(&self, issue: &Path, history: u32) -> Result<PathBuf> {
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
        for (key, value) in [
            ("agent", self.agent.as_deref()),
            ("agent_requested", self.agent_requested.as_deref()),
            ("agent_fallback", self.agent_fallback.as_deref()),
        ] {
            if let Some(value) = value.map(str::trim).filter(|value| !value.is_empty()) {
                front.set(key, value);
            }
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
        if let Some(agent) = self
            .agent
            .as_deref()
            .map(str::trim)
            .filter(|agent| !agent.is_empty())
        {
            body.push_str(&format!("\nAgent: {agent}\n"));
        }
        if let Some(requested) = self
            .agent_requested
            .as_deref()
            .map(str::trim)
            .filter(|requested| !requested.is_empty())
        {
            let fallback = self
                .agent_fallback
                .as_deref()
                .map(str::trim)
                .filter(|fallback| !fallback.is_empty())
                .unwrap_or("unavailable");
            body.push_str(&format!(
                "\nAgent: harness default (requested `{requested}`, {fallback})\n"
            ));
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
        let document = Document::new(front, body);
        document.write_atomic(&path)?;
        document.write_atomic(&Self::attempt_path(issue, &self.step, self.task, history))?;
        Ok(path)
    }
}

/// The highest attempt number already archived for this step/task.
///
/// The number is read from `attempts/` itself, so a resumed run continues the
/// numbering instead of overwriting an earlier attempt's copy. Both the step
/// evidence (`<name>-a<N>.md`) and the session record
/// (`<name>-a<N>-session.md`) are read; a produced artifact is not, because
/// its name is the artifact's, not the step's.
pub fn attempt_high_water(issue: &Path, step: &str, task: Option<u32>) -> u32 {
    let prefix = match task {
        Some(task) => format!("{step}-task-{task:02}-a"),
        None => format!("{step}-a"),
    };
    let Ok(entries) = fs::read_dir(issue.join(ATTEMPTS_DIR)) else {
        return 0;
    };
    entries
        .flatten()
        .filter_map(|entry| {
            let name = entry.file_name();
            let name = name.to_string_lossy();
            let rest = name.strip_prefix(&prefix)?;
            let number = rest
                .strip_suffix("-session.md")
                .or_else(|| rest.strip_suffix(".md"))?;
            if number.is_empty() || !number.chars().all(|character| character.is_ascii_digit()) {
                return None;
            }
            number.parse::<u32>().ok()
        })
        .max()
        .unwrap_or(0)
}

/// Where one attempt's copy of a produced artifact lives under `issue`.
///
/// `review-02.md` becomes `attempts/review-02-a1.md`; a folder in the artifact
/// path is kept under `attempts/` so two artifacts with the same stem in
/// different folders cannot collide.
pub fn artifact_attempt_path(issue: &Path, artifact: &str, attempt: u32) -> PathBuf {
    let path = Path::new(artifact);
    let stem = path
        .file_stem()
        .and_then(|stem| stem.to_str())
        .unwrap_or("artifact");
    let name = match path.extension().and_then(|extension| extension.to_str()) {
        Some(extension) => format!("{stem}-a{attempt}.{extension}"),
        None => format!("{stem}-a{attempt}"),
    };
    match path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
    {
        Some(parent) => issue.join(ATTEMPTS_DIR).join(parent).join(name),
        None => issue.join(ATTEMPTS_DIR).join(name),
    }
}

/// Archive `artifact` as this attempt's copy when the attempt changed it.
///
/// `before` is the artifact's contents before the attempt started, or `None`
/// when it did not exist. A failed attempt that never rewrote the artifact
/// leaves the previous attempt's file in place; comparing the contents keeps
/// that older file from being mislabelled as this attempt's output.
pub(crate) fn archive_produced(
    issue: &Path,
    artifact: &str,
    attempt: u32,
    before: Option<&str>,
) -> Result<Option<PathBuf>> {
    let source = issue.join(artifact);
    let Ok(after) = fs::read_to_string(&source) else {
        return Ok(None);
    };
    if before == Some(after.as_str()) {
        return Ok(None);
    }
    let path = artifact_attempt_path(issue, artifact, attempt);
    crate::artifact::write_atomic(&path, &after)?;
    Ok(Some(path))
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
            agent: None,
            agent_requested: None,
            agent_fallback: None,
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
    fn a_newer_attempt_rewrites_the_step_file_and_keeps_both_attempts() {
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

        let first_attempt = dir.path().join("attempts/test-task-01-a1.md");
        let second_attempt = dir.path().join("attempts/test-task-01-a2.md");
        let kept_first = fs::read_to_string(&first_attempt).expect("the first attempt is kept");
        let kept_second = fs::read_to_string(&second_attempt).expect("the second attempt is kept");
        assert!(kept_first.contains("old failure"), "{kept_first}");
        assert!(kept_second.contains("new success"), "{kept_second}");
        assert_eq!(
            StepEvidence::read(&first_attempt).expect("first attempt reads"),
            first
        );
        assert_eq!(
            StepEvidence::read(&second_attempt).expect("second attempt reads"),
            second
        );
    }

    #[test]
    fn attempt_paths_keep_the_task_number_and_attempt() {
        let dir = TempDir::new();
        assert_eq!(
            StepEvidence::attempt_path(dir.path(), "code", Some(2), 3),
            dir.path().join("attempts/code-task-02-a3.md")
        );
        assert_eq!(
            StepEvidence::attempt_path(dir.path(), "analyze", None, 1),
            dir.path().join("attempts/analyze-a1.md")
        );
        assert_eq!(
            artifact_attempt_path(dir.path(), "review-02.md", 2),
            dir.path().join("attempts/review-02-a2.md")
        );
        assert_eq!(
            artifact_attempt_path(dir.path(), "reviews/review.md", 1),
            dir.path().join("attempts/reviews/review-a1.md")
        );
    }

    #[test]
    fn a_changed_artifact_is_archived_and_an_unchanged_one_is_not() {
        let dir = TempDir::new();
        let artifact = dir.path().join("review-01.md");
        fs::write(&artifact, "---\nverdict: changes\n---\nfirst").expect("first artifact");
        let first = archive_produced(dir.path(), "review-01.md", 1, None)
            .expect("archive reads")
            .expect("the first attempt is archived");
        assert_eq!(first, dir.path().join("attempts/review-01-a1.md"));
        assert_eq!(
            fs::read_to_string(&first).expect("archived"),
            "---\nverdict: changes\n---\nfirst"
        );

        // An attempt that failed before rewriting the artifact leaves the old
        // bytes in place: they must not be relabelled as attempt 2.
        let unchanged = archive_produced(
            dir.path(),
            "review-01.md",
            2,
            Some("---\nverdict: changes\n---\nfirst"),
        )
        .expect("archive reads");
        assert_eq!(unchanged, None);
        assert!(!dir.path().join("attempts/review-01-a2.md").exists());

        fs::write(&artifact, "---\nverdict: ready\n---\nsecond").expect("second artifact");
        let third = archive_produced(
            dir.path(),
            "review-01.md",
            3,
            Some("---\nverdict: changes\n---\nfirst"),
        )
        .expect("archive reads")
        .expect("the changed artifact is archived");
        assert_eq!(third, dir.path().join("attempts/review-01-a3.md"));
        assert_eq!(
            fs::read_to_string(&third).expect("archived"),
            "---\nverdict: ready\n---\nsecond"
        );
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
            agent: None,
            agent_requested: None,
            agent_fallback: None,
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
