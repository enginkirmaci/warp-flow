//! Session files: one markdown record per harness session.
//!
//! The run screen reads these to show what the harness was asked and answered;
//! the door is the only place that knows a session id, and this is where it
//! becomes markdown a person (and the engine's own record) can read. One file
//! per step and task, rewritten on every attempt — a session replaces its
//! previous attempt, it never appends to it, so the file always describes the
//! session `run.md`'s newest row names. Every attempt's own copy is kept under
//! `attempts/` as `attempts/<step>[-task-NN]-a<attempt>-session.md`.
//!
//! The **scheduler thread** calls [`write`], never the harness: the engine is
//! the issue folder's only writer, and a session is one more record it writes
//! after the worker reports. A harness leaves a [`SessionRecord`] on its
//! request instead.

use std::path::{Path, PathBuf};
use std::time::SystemTime;

use crate::Result;
use crate::artifact::{Document, FrontMatter};
use crate::harness::SessionRecord;
use crate::run::timestamp;

/// How much of a session's transcript is kept, in bytes.
///
/// A session file is rewritten on every attempt and committed with the issue
/// folder at each of the engine's commit points, so an uncapped transcript is a
/// repository that grows with every retry: one long session plus twenty tasks
/// is megabytes under `.scratch/` that nobody re-reads. The cap is the gate
/// capture's own [`crate::gate::TAIL_BYTES`] — the same 64 KiB, for the same
/// reason: the end of a transcript is what a person (and the next attempt)
/// reads, and 64 KiB is far more than any step's conclusion needs.
pub const TRANSCRIPT_BYTES: usize = 64 * 1024;

/// Where a session file lives: `sessions/<step>.md`, or
/// `sessions/<step>-task-NN.md` for a per-task step.
pub(crate) fn path(issue: &Path, step: &str, task: Option<u32>) -> PathBuf {
    let name = match task {
        Some(task) => format!("{step}-task-{task:02}.md"),
        None => format!("{step}.md"),
    };
    issue.join("sessions").join(name)
}

/// Where one attempt's own copy of a session record lives.
pub(crate) fn attempt_path(issue: &Path, step: &str, task: Option<u32>, attempt: u32) -> PathBuf {
    let name = match task {
        Some(task) => format!("{step}-task-{task:02}"),
        None => step.to_owned(),
    };
    issue
        .join(crate::evidence::ATTEMPTS_DIR)
        .join(format!("{name}-a{attempt}-session.md"))
}

/// Write the session file and its `attempts/` copy under an explicit history
/// number, shared with the step evidence and produced artifact of the attempt.
///
/// The write is atomic, and the canonical file is replaced rather than
/// appended: the newest attempt is the session the run's log names, and an
/// older transcript beside it would be read as a second session that never
/// happened. The attempt's own copy under `attempts/` keeps that older
/// transcript readable.
///
/// Only the last [`TRANSCRIPT_BYTES`] of the transcript are kept. The body
/// opens with a marker saying how much was dropped and naming the harness's own
/// session id, because that id is where the whole transcript still lives: the
/// file is the run's readable record, not a second copy of the harness's log.
pub(crate) fn write_attempt(
    issue: &Path,
    step: &str,
    task: Option<u32>,
    attempt: u32,
    history: u32,
    record: &SessionRecord,
) -> Result<PathBuf> {
    let path = path(issue, step, task);
    let mut front = FrontMatter::new();
    front.set("session", record.session.clone());
    front.set("harness", record.harness.clone());
    if let Some(agent) = &record.agent {
        front.set("agent", agent.clone());
    }
    front.set("step", step);
    if let Some(task) = task {
        front.set("task", format!("{task:02}"));
    }
    front.set("attempt", attempt.to_string());
    // The durable round identity matches the `attempts/` suffix; the window
    // `attempt` above is the budget attempt and can lag behind it after a
    // rework edge.
    front.set("round", history.to_string());
    front.set("status", record.status.clone());
    front.set("updated", timestamp(SystemTime::now()));

    let mut body = format!("# Session: {step}\n\n");
    // Transcripts are committed with the issue folder, so secrets are
    // redacted before clipping and storing; existing files are not rewritten.
    let text = crate::redact::redact(record.text.trim());
    if text.is_empty() {
        body.push_str("_The session reported no text._\n");
    } else {
        let (dropped, kept) = clip_tail(&text, TRANSCRIPT_BYTES);
        if dropped > 0 {
            body.push_str(&format!(
                "> Transcript clipped: the first {dropped} bytes were dropped, and the last \
                 {} bytes are below. The whole transcript is harness session `{}`.\n\n",
                kept.len(),
                session_id(record)
            ));
        }
        body.push_str(kept);
        body.push('\n');
    }
    let document = Document::new(front, body);
    document.write_atomic(&path)?;
    document.write_atomic(&attempt_path(issue, step, task, history))?;
    Ok(path)
}

/// The harness's own id for the session, or a word saying it gave none.
fn session_id(record: &SessionRecord) -> &str {
    let id = record.session.trim();
    if id.is_empty() { "unknown" } else { id }
}

/// The tail of `text` that fits in `limit` bytes, and how many bytes were
/// dropped.
///
/// The cut walks forward onto a character boundary, so the kept slice is a
/// valid `str` even though the limit is in bytes: a transcript is the harness's
/// own prose, and slicing through a multi-byte character would panic rather
/// than clip. A text that already fits is returned whole with a zero count, so
/// a short session writes exactly what it always did.
fn clip_tail(text: &str, limit: usize) -> (usize, &str) {
    if text.len() <= limit {
        return (0, text);
    }
    let mut start = text.len() - limit;
    while start < text.len() && !text.is_char_boundary(start) {
        start += 1;
    }
    (start, &text[start..])
}

#[cfg(test)]
mod tests {
    use super::*;

    fn record(status: &str, text: &str) -> SessionRecord {
        SessionRecord {
            harness: "opencode".to_owned(),
            session: "ses_abc".to_owned(),
            status: status.to_owned(),
            text: text.to_owned(),
            agent: None,
        }
    }

    fn scratch(name: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("warp-flow-session-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("issue folder");
        dir
    }

    #[test]
    fn a_session_becomes_markdown_in_the_issue_folder() {
        let issue = scratch("shape");
        let path = write_attempt(
            &issue,
            "code",
            Some(2),
            1,
            1,
            &record("done", "I added the offset."),
        )
        .expect("the session is written");
        assert_eq!(
            path,
            issue.join("sessions/code-task-02.md"),
            "one file per step and task"
        );
        let document = Document::read(&path).expect("it parses");
        assert_eq!(document.front.get("session"), Some("ses_abc"));
        assert_eq!(document.front.get("harness"), Some("opencode"));
        assert_eq!(document.front.get("step"), Some("code"));
        assert_eq!(document.front.get("task"), Some("02"));
        assert_eq!(document.front.get("attempt"), Some("1"));
        assert_eq!(document.front.get("status"), Some("done"));
        assert!(document.body.contains("I added the offset."));
        let _ = std::fs::remove_dir_all(&issue);
    }

    #[test]
    fn a_second_attempt_replaces_the_session_file_and_keeps_both_attempts() {
        let issue = scratch("replace");
        let first = write_attempt(&issue, "code", None, 1, 1, &record("failed", "first try"))
            .expect("the first attempt writes");
        let second = write_attempt(&issue, "code", None, 2, 2, &record("done", "second try"))
            .expect("the second attempt writes");
        assert_eq!(first, second, "the same step replaces its own session file");
        let text = std::fs::read_to_string(&second).expect("the file");
        assert!(text.contains("second try"), "{text}");
        assert!(
            !text.contains("first try"),
            "the old attempt is gone: {text}"
        );
        let first_attempt =
            std::fs::read_to_string(issue.join("attempts/code-a1-session.md")).expect("first kept");
        let second_attempt = std::fs::read_to_string(issue.join("attempts/code-a2-session.md"))
            .expect("second kept");
        assert!(first_attempt.contains("first try"), "{first_attempt}");
        assert!(second_attempt.contains("second try"), "{second_attempt}");
        assert_eq!(
            attempt_path(&issue, "code", Some(2), 3),
            issue.join("attempts/code-task-02-a3-session.md")
        );
        let _ = std::fs::remove_dir_all(&issue);
    }

    /// A transcript longer than the cap keeps its end, says how much it
    /// dropped, and names the harness session that still holds the whole of it.
    #[test]
    fn a_long_transcript_is_capped_and_says_what_it_dropped() {
        let issue = scratch("cap");
        // 300 KiB: several times the cap, and the head must not reach the file.
        let mut text = String::with_capacity(300 * 1024);
        text.push_str("the opening line that must be dropped\n");
        while text.len() < 300 * 1024 {
            text.push_str("a middle line that pads the transcript out\n");
        }
        text.push_str("the closing line that must survive\n");
        let path = write_attempt(&issue, "code", None, 1, 1, &record("done", &text))
            .expect("the session is written");

        let written = std::fs::read_to_string(&path).expect("the file");
        assert!(
            written.len() <= TRANSCRIPT_BYTES + 1024,
            "the body is capped at {TRANSCRIPT_BYTES} bytes, got {}",
            written.len()
        );
        assert!(
            written.contains("Transcript clipped:"),
            "the file says it was clipped: {}",
            &written[..written.len().min(400)]
        );
        assert!(
            written.contains("ses_abc"),
            "the marker names the harness session that holds the whole transcript"
        );
        assert!(
            written.contains("the closing line that must survive"),
            "the end of the transcript is kept"
        );
        assert!(
            !written.contains("the opening line that must be dropped"),
            "the head of a 300 KiB transcript is not kept"
        );
        let _ = std::fs::remove_dir_all(&issue);
    }

    /// A transcript that already fits is written whole, with no marker: the cap
    /// must not make every ordinary session file carry a clipping notice.
    #[test]
    fn a_short_transcript_is_written_whole_without_a_marker() {
        let issue = scratch("short");
        let path = write_attempt(
            &issue,
            "code",
            None,
            1,
            1,
            &record("done", "short and sweet"),
        )
        .expect("the session is written");
        let written = std::fs::read_to_string(&path).expect("the file");
        assert!(written.contains("short and sweet"), "{written}");
        assert!(!written.contains("Transcript clipped:"), "{written}");
        let _ = std::fs::remove_dir_all(&issue);
    }

    /// The byte cap never splits a character: a transcript of multi-byte text
    /// clips onto a boundary instead of panicking.
    #[test]
    fn a_clip_lands_on_a_character_boundary() {
        // four-byte characters, so `len - limit` is almost never a boundary
        let text = "🦀".repeat(TRANSCRIPT_BYTES);
        let (dropped, kept) = clip_tail(&text, TRANSCRIPT_BYTES);
        assert!(dropped > 0, "the fixture must be over the cap");
        assert!(kept.len() <= TRANSCRIPT_BYTES, "{}", kept.len());
        assert!(text.is_char_boundary(dropped), "the cut is on a boundary");
        assert!(
            kept.starts_with('🦀'),
            "the tail begins at a whole character"
        );
    }

    #[test]
    fn a_transcript_is_redacted_before_storing_and_carries_its_round() {
        let issue = scratch("redact");
        let text = "export GITHUB_TOKEN=ghp_SENTINEL_TRANSCRIPT_TOKEN\n\
                    Authorization: Bearer SENTINEL_TRANSCRIPT_BEARER\n\
                    password=SENTINEL_TRANSCRIPT_PASSWORD\n\
                    -----BEGIN RSA PRIVATE KEY-----\nSENTINEL_TRANSCRIPT_KEY\n\
                    -----END RSA PRIVATE KEY-----";
        let path = write_attempt(&issue, "code", None, 1, 3, &record("done", text))
            .expect("the session is written");
        for path in [path.clone(), issue.join("attempts/code-a3-session.md")] {
            let written = std::fs::read_to_string(&path).expect("the file");
            for secret in [
                "SENTINEL_TRANSCRIPT_TOKEN",
                "SENTINEL_TRANSCRIPT_BEARER",
                "SENTINEL_TRANSCRIPT_PASSWORD",
                "SENTINEL_TRANSCRIPT_KEY",
            ] {
                assert!(!written.contains(secret), "{secret} leaked in {written}");
            }
            assert!(written.contains("<redacted>"), "{written}");
            let document = Document::read(&path).expect("parses");
            assert_eq!(document.front.get("round"), Some("3"));
            assert_eq!(document.front.get("attempt"), Some("1"));
        }
        let _ = std::fs::remove_dir_all(&issue);
    }
}
