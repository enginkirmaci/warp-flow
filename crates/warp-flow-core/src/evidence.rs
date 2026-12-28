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
    /// Which attempt this is inside the current attempt window, from 1.
    ///
    /// This is the budget attempt (`attempt` of `of`), not the durable round:
    /// a rework edge leaves the attempt budget whole, so two edge rounds can
    /// share one attempt number. The durable identity is [`StepEvidence::round`].
    pub attempt: u32,
    /// The durable attempt/round number for this step and task, matching the
    /// `-a<N>` suffix of the file under `attempts/`. It counts every attempt
    /// over the whole run, including edge rounds, and never resets.
    pub round: Option<u32>,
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
    /// The gate's last 20 output lines, after secret redaction.
    pub output: Option<String>,
    /// The path of the full (bounded, redacted) gate log artifact under the
    /// issue folder, relative to it, when one was stored for this attempt.
    ///
    /// `None` for a record written before full logs were kept, and for every
    /// attempt that produced no output: the screen then falls back to the
    /// twenty-line `output` tail above.
    pub full_log: Option<String>,
    /// Whether the stored gate log is the last [`crate::gate::FULL_LOG_BYTES`]
    /// of a longer output, so the beginning was dropped.
    pub output_truncated: bool,
    /// The last observed state of an attempt that is still running, e.g.
    /// `starting`, `busy`, `working`, `failed` or `timed-out`.
    ///
    /// Only an in-progress attempt (`outcome: running`) uses it; a finished
    /// attempt has its own outcome.
    pub progress_status: Option<String>,
    /// When the running attempt's `progress_status` was last observed, RFC
    /// 3339 UTC.
    pub progress_at: Option<String>,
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

    /// Where the full gate log for this attempt lives under `issue`.
    pub fn gate_log_path(issue: &Path, step: &str, task: Option<u32>, attempt: u32) -> PathBuf {
        issue.join(Self::gate_log_relative(step, task, attempt))
    }

    /// The full gate log's path relative to the issue folder, as stored in
    /// `output_log:`.
    pub fn gate_log_relative(step: &str, task: Option<u32>, attempt: u32) -> String {
        let name = match task {
            Some(task) => format!("{step}-task-{task:02}"),
            None => step.to_owned(),
        };
        format!("{ATTEMPTS_DIR}/{name}-a{attempt}-gate.log")
    }

    /// Write the full (bounded, redacted) gate log for this attempt.
    ///
    /// The log is an attempt artifact under `attempts/`, not a second record:
    /// it keeps the command's complete output after redaction up to the
    /// caller's bound, and a truncated log opens with one marker line naming
    /// the bound so a reader never mistakes the end for the whole output.
    pub fn write_gate_log(
        issue: &Path,
        step: &str,
        task: Option<u32>,
        attempt: u32,
        output: &str,
        truncated: bool,
    ) -> Result<PathBuf> {
        let path = Self::gate_log_path(issue, step, task, attempt);
        let redacted = crate::redact::redact(output);
        let mut body = String::with_capacity(redacted.len() + 128);
        if truncated {
            body.push_str(&format!(
                "# [warp-flow: gate output exceeded {} bytes; only the last {} bytes are kept]\n",
                crate::gate::FULL_LOG_BYTES,
                crate::gate::FULL_LOG_BYTES
            ));
        }
        body.push_str(&redacted);
        if !body.ends_with('\n') {
            body.push('\n');
        }
        crate::artifact::write_atomic(&path, &body)?;
        Ok(path)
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
        let round = optional("round")
            .map(|value| {
                value
                    .parse::<u32>()
                    .map_err(|_| Error::malformed("step evidence", "`round` is not a number"))
            })
            .transpose()?;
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
        let output_truncated = optional("output_truncated")
            .map(|value| value.eq_ignore_ascii_case("true"))
            .unwrap_or(false);
        Ok(Self {
            step,
            task,
            kind,
            attempt,
            round,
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
            full_log: optional("output_log"),
            output_truncated,
            progress_status: optional("progress_status"),
            progress_at: optional("progress_at"),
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
        let (path, document) = self.render(issue, history);
        document.write_atomic(&path)?;
        document.write_atomic(&Self::attempt_path(issue, &self.step, self.task, history))?;
        Ok(path)
    }

    /// Write only the canonical `steps/` evidence for an attempt that is still
    /// running.
    ///
    /// An in-progress attempt is not archived under `attempts/`: it has not
    /// finished, and the archive is the run's history of finished attempts.
    /// The canonical file is replaced by the attempt's finished evidence when
    /// the scheduler records it (or by the next attempt's evidence after a
    /// crash), so a restarted run never keeps a stale "running" record as an
    /// attempt copy.
    pub fn write_running(&self, issue: &Path) -> Result<PathBuf> {
        let history = self
            .round
            .unwrap_or_else(|| attempt_high_water(issue, &self.step, self.task) + 1);
        let (path, document) = self.render(issue, history);
        document.write_atomic(&path)?;
        Ok(path)
    }

    /// The canonical path and rendered markdown for this evidence at `history`.
    fn render(&self, _issue: &Path, history: u32) -> (PathBuf, Document) {
        let mut front = FrontMatter::new();
        front.set("step", self.step.clone());
        if let Some(task) = self.task {
            front.set("task", format!("{task:02}"));
        }
        front.set("kind", self.kind.clone());
        front.set("attempt", self.attempt.to_string());
        front.set("round", history.to_string());
        front.set("outcome", self.outcome.clone());
        front.set("started", self.started.clone());
        front.set("finished", self.finished.clone());
        front.set("duration_ms", self.duration_ms.to_string());
        if let Some(waited) = self.waited_ms {
            front.set("waited_ms", waited.to_string());
        }
        // Redact before storing: a command can carry a credential inline, and
        // the issue folder is committed with the run's records.
        let command = self
            .command
            .as_deref()
            .map(str::trim)
            .filter(|command| !command.is_empty())
            .map(crate::redact::redact);
        if let Some(command) = command.as_deref() {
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
        if let Some(log) = self
            .full_log
            .as_deref()
            .map(str::trim)
            .filter(|log| !log.is_empty())
        {
            front.set("output_log", log);
        }
        if self.output_truncated {
            front.set("output_truncated", "true");
        }
        for (key, value) in [
            ("progress_status", self.progress_status.as_deref()),
            ("progress_at", self.progress_at.as_deref()),
        ] {
            if let Some(value) = value.map(str::trim).filter(|value| !value.is_empty()) {
                front.set(key, value);
            }
        }

        let mut body = format!("# Step evidence: {}", self.step);
        if let Some(task) = self.task {
            body.push_str(&format!(" · task {task:02}"));
        }
        body.push_str(&format!(
            "\n\nAttempt {} · round {} · {}",
            self.attempt, history, self.outcome
        ));
        if self.duration_ms > 0 {
            body.push_str(&format!(" · {} ms", self.duration_ms));
        }
        if let Some(waited) = self.waited_ms {
            body.push_str(&format!(" · waited {waited} ms"));
        }
        body.push('\n');
        if let Some(command) = command.as_deref() {
            body.push_str(&format!("\nCommand: {command}\n"));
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
        if let Some(status) = self
            .progress_status
            .as_deref()
            .map(str::trim)
            .filter(|status| !status.is_empty())
        {
            body.push_str(&format!("\nProgress: {status}"));
            if let Some(at) = self
                .progress_at
                .as_deref()
                .map(str::trim)
                .filter(|at| !at.is_empty())
            {
                body.push_str(&format!(" at {at}"));
            }
            body.push('\n');
        }
        // Redact the tail before writing both the canonical file and the
        // attempt copy; existing records on disk are never rewritten.
        let output = self.output.as_deref().map(crate::redact::redact);
        if let Some(output) = &output {
            body.push_str(&format!("\n{OUTPUT_HEADING}\n\n"));
            body.push_str(output);
            if !output.ends_with('\n') {
                body.push('\n');
            }
        }
        let document = Document::new(front, body);
        (Self::path(_issue, &self.step, self.task), document)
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
            round: Some(1),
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
            full_log: None,
            output_truncated: false,
            progress_status: None,
            progress_at: None,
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
    fn a_running_attempt_writes_only_the_canonical_evidence_and_its_progress() {
        let dir = TempDir::new();
        let running = StepEvidence {
            outcome: "running".to_owned(),
            finished: String::new(),
            duration_ms: 0,
            output: None,
            session: Some("ses_live".to_owned()),
            progress_status: Some("busy".to_owned()),
            progress_at: Some("2026-12-20T22:21:40Z".to_owned()),
            ..gate()
        };
        let path = running.write_running(dir.path()).expect("writes");
        assert_eq!(path, dir.path().join("steps/test-task-01.md"));
        assert!(
            !dir.path().join("attempts/test-task-01-a1.md").exists(),
            "an in-progress attempt is not archived as a finished attempt"
        );
        let read = StepEvidence::read(&path).expect("reads");
        assert_eq!(read.outcome, "running");
        assert_eq!(read.round, Some(1));
        assert_eq!(read.session.as_deref(), Some("ses_live"));
        assert_eq!(read.progress_status.as_deref(), Some("busy"));
        assert_eq!(read.progress_at.as_deref(), Some("2026-12-20T22:21:40Z"));
        assert!(
            fs::read_to_string(&path)
                .unwrap()
                .contains("Progress: busy at")
        );
    }

    #[test]
    fn a_full_gate_log_is_an_attempt_artifact_and_old_records_keep_reading() {
        let dir = TempDir::new();
        let relative = StepEvidence::gate_log_relative("test", Some(1), 2);
        assert_eq!(relative, "attempts/test-task-01-a2-gate.log");
        let log = StepEvidence::write_gate_log(
            dir.path(),
            "test",
            Some(1),
            2,
            "line 1\nline 2\ntoken=SENTINEL_FULL_LOG_TOKEN\n",
            false,
        )
        .expect("the log writes");
        assert_eq!(log, dir.path().join(&relative));
        let written = fs::read_to_string(&log).expect("read log");
        assert!(written.contains("line 1"), "{written}");
        assert!(!written.contains("SENTINEL_FULL_LOG_TOKEN"), "{written}");
        assert!(written.contains("<redacted>"), "{written}");

        let with_log = StepEvidence {
            round: Some(2),
            full_log: Some(relative.clone()),
            output_truncated: true,
            ..gate()
        };
        let path = with_log.write_attempt(dir.path(), 2).expect("writes");
        let raw = fs::read_to_string(&path).expect("read");
        assert!(
            raw.contains("output_log: attempts/test-task-01-a2-gate.log"),
            "{raw}"
        );
        assert!(raw.contains("output_truncated: true"), "{raw}");
        assert_eq!(StepEvidence::read(&path).expect("reads"), with_log);

        // An old record without the new fields still reads, with no full log.
        let old = StepEvidence::parse(
            "---\nstep: test\nkind: gate\nattempt: 1\noutcome: passed\n---\n\n\
             ## Output (last 20 lines)\n\nold tail\n",
        )
        .expect("old evidence reads");
        assert_eq!(old.full_log, None);
        assert!(!old.output_truncated);
        assert_eq!(old.output.as_deref(), Some("old tail"));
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
            round: Some(2),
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
            round: Some(1),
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
            full_log: None,
            output_truncated: false,
            progress_status: None,
            progress_at: None,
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

    #[test]
    fn evidence_keeps_its_round_and_redacts_output_and_command_before_storing() {
        let dir = TempDir::new();
        let evidence = StepEvidence {
            command: Some("curl -H 'Authorization: Bearer SENTINEL_CMD_TOKEN' x".to_owned()),
            output: Some(
                "token=SENTINEL_OUTPUT_TOKEN\n-----BEGIN RSA PRIVATE KEY-----\n\
                 SENTINEL_KEY_BODY\n-----END RSA PRIVATE KEY-----\n"
                    .to_owned(),
            ),
            ..gate()
        };
        let path = evidence.write_attempt(dir.path(), 4).expect("writes");
        for path in [path.clone(), dir.path().join("attempts/test-task-01-a4.md")] {
            let raw = fs::read_to_string(&path).expect("read raw");
            for secret in [
                "SENTINEL_CMD_TOKEN",
                "SENTINEL_OUTPUT_TOKEN",
                "SENTINEL_KEY_BODY",
            ] {
                assert!(!raw.contains(secret), "{secret} leaked in {raw}");
            }
            assert!(raw.contains("<redacted>"), "{raw}");
            let document = Document::read(&path).expect("parses");
            assert_eq!(document.front.get("round"), Some("4"));
            assert_eq!(document.front.get("attempt"), Some("1"));
        }
        let read = StepEvidence::read(&path).expect("reads");
        assert_eq!(read.round, Some(4));
        assert_eq!(read.attempt, 1);
    }

    #[test]
    fn a_record_without_a_round_field_still_parses() {
        let old = StepEvidence::parse(
            "---\nstep: test\nkind: gate\nattempt: 1\noutcome: passed\n---\n# old\n",
        )
        .expect("old evidence parses");
        assert_eq!(old.round, None);
        assert_eq!(old.attempt, 1);
    }
}
