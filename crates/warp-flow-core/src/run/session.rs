//! Questions, repairs, sessions and the `run.md` record.
//!
//! The engine is the only producer of `questions/<NN>.md` and the only writer
//! of `run.md`; both are written here, on the scheduler thread.

use std::collections::BTreeMap;
use std::fs;
use std::io::ErrorKind;
use std::path::Component;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use super::*;
use crate::evidence::StepEvidence;
use crate::graph::{MAX_TEXT_ANSWER_CHARS, QuestionAsk};

/// A fresh, random-looking hex nonce for one waiting question (ADR-0031).
///
/// The core has no RNG dependency; the nonce only has to be unpredictable and
/// unique per wait, which a timestamp, pid and counter hashed together give.
pub(crate) fn fresh_nonce() -> String {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    let seed = format!(
        "{}-{}-{}",
        std::process::id(),
        nanos,
        NEXT.fetch_add(1, Ordering::Relaxed)
    );
    crate::hash::sha256_hex(seed.as_bytes())[..32].to_owned()
}

/// Resolve a recorded path relative to the issue folder, refusing absolute and
/// parent-traversing paths and anything that resolves outside the folder.
pub(crate) fn resolve_inside_issue(issue: &Path, relative: &str) -> Option<PathBuf> {
    let relative = relative.trim();
    if relative.is_empty() {
        return None;
    }
    let path = Path::new(relative);
    if path.is_absolute() {
        return None;
    }
    let mut clean = PathBuf::new();
    for component in path.components() {
        match component {
            Component::Normal(part) => clean.push(part),
            Component::CurDir => {}
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => return None,
        }
    }
    if clean.as_os_str().is_empty() {
        return None;
    }
    let candidate = issue.join(&clean);
    let issue_canon = issue.canonicalize().ok()?;
    let candidate_canon = candidate.canonicalize().ok()?;
    if !candidate_canon.starts_with(&issue_canon) {
        return None;
    }
    Some(candidate)
}

/// `path` as a `/`-joined path relative to `issue`, when it is inside it.
pub(crate) fn relative_inside_issue(issue: &Path, path: &Path) -> Option<String> {
    let relative = path.strip_prefix(issue).ok()?;
    let mut parts = Vec::new();
    for component in relative.components() {
        match component {
            Component::Normal(part) => parts.push(part.to_string_lossy().into_owned()),
            Component::CurDir => {}
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => return None,
        }
    }
    if parts.is_empty() {
        None
    } else {
        Some(parts.join("/"))
    }
}

/// What a person's answer to an approval question means.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum AnswerWord {
    Yes,
    No,
    /// A word outside the approval vocabulary; the run stops rather than
    /// guessing which way it points.
    Other,
}

/// The shape a question step asks and the options an answer must come from
/// (ADR-0034).
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct QuestionShape {
    /// The declared shape: approve, select, multi or text.
    pub ask: QuestionAsk,
    /// The accepted choices: `yes, no` for approve, the declared options for
    /// select and multi, and nothing for text.
    pub options: Vec<String>,
}

impl QuestionShape {
    /// Read the shape a question step declares.
    ///
    /// An `ask` word the engine does not know is an error rather than an
    /// approval, so a malformed graph cannot silently ask the wrong question.
    pub(crate) fn of(step: &Step) -> Result<Self> {
        let ask = step.question_ask().ok_or_else(|| {
            Error::Workflow(format!(
                "question step `{}` asks `{}`, which is not a question shape",
                step.id,
                step.ask
                    .as_deref()
                    .unwrap_or(crate::graph::DEFAULT_QUESTION_ASK)
            ))
        })?;
        let options = match ask {
            QuestionAsk::Approve => vec!["yes".to_owned(), "no".to_owned()],
            QuestionAsk::Select | QuestionAsk::Multi => step.options.clone().unwrap_or_default(),
            QuestionAsk::Text => Vec::new(),
        };
        Ok(Self { ask, options })
    }

    /// The `options:` front-matter value, or `None` when the shape carries
    /// none (`text`).
    pub(crate) fn options_line(&self) -> Option<String> {
        match self.ask {
            QuestionAsk::Approve | QuestionAsk::Select | QuestionAsk::Multi => {
                Some(self.options.join(", "))
            }
            QuestionAsk::Text => None,
        }
    }

    /// The options as one human list, for the question body and repairs.
    pub(crate) fn options_list(&self) -> String {
        if self.options.is_empty() {
            return "none declared".to_owned();
        }
        self.options
            .iter()
            .map(|option| format!("`{option}`"))
            .collect::<Vec<_>>()
            .join(", ")
    }

    /// What a valid answer looks like, for the question file and a repair.
    pub(crate) fn answer_help(&self) -> String {
        match self.ask {
            QuestionAsk::Approve => "answer `yes` or `no`".to_owned(),
            QuestionAsk::Select => format!("answer exactly one of: {}", self.options_list()),
            QuestionAsk::Multi => format!(
                "answer one or more of: {} (comma-separated, each at most once)",
                self.options_list()
            ),
            QuestionAsk::Text => {
                format!("answer non-empty text (at most {MAX_TEXT_ANSWER_CHARS} characters)")
            }
        }
    }
}

/// Check a typed question's `answer:` value against the declared shape.
///
/// Returns the accepted answer (canonical: the option for `select`, the chosen
/// options in option order for `multi`, the trimmed text for `text`) or a
/// reason naming the shape and the allowed options. `approve` keeps its own
/// [`Runner::answer_word`] vocabulary and is not judged here.
pub(crate) fn validate_typed_answer(
    shape: &QuestionShape,
    answer: Option<&str>,
) -> std::result::Result<String, String> {
    let Some(answer) = answer.map(str::trim).filter(|answer| !answer.is_empty()) else {
        return Err(format!(
            "the question has no `answer:` value; {}",
            shape.answer_help()
        ));
    };
    match shape.ask {
        QuestionAsk::Approve => Ok(answer.to_owned()),
        QuestionAsk::Select => {
            if shape.options.iter().any(|option| option == answer) {
                Ok(answer.to_owned())
            } else {
                Err(format!(
                    "`{answer}` is not one of the options; {}",
                    shape.answer_help()
                ))
            }
        }
        QuestionAsk::Multi => {
            let mut chosen: Vec<&str> = Vec::new();
            for part in answer.split(',') {
                let option = part.trim();
                if option.is_empty() {
                    return Err(format!(
                        "the answer has an empty option between commas; {}",
                        shape.answer_help()
                    ));
                }
                if !shape.options.iter().any(|allowed| allowed == option) {
                    return Err(format!(
                        "`{option}` is not one of the options; {}",
                        shape.answer_help()
                    ));
                }
                if chosen.contains(&option) {
                    return Err(format!(
                        "`{option}` is listed more than once; {}",
                        shape.answer_help()
                    ));
                }
                chosen.push(option);
            }
            // Canonical answer: the chosen options in option order.
            let ordered: Vec<&str> = shape
                .options
                .iter()
                .filter(|option| chosen.contains(&option.as_str()))
                .map(String::as_str)
                .collect();
            Ok(ordered.join(", "))
        }
        QuestionAsk::Text => {
            let count = answer.chars().count();
            if count > MAX_TEXT_ANSWER_CHARS {
                return Err(format!(
                    "the answer is {count} characters; {}",
                    shape.answer_help()
                ));
            }
            Ok(answer.to_owned())
        }
    }
}

/// The next free `NN.md` number in a questions or repairs directory.
pub(crate) fn next_number(dir: &Path) -> Result<u32> {
    let mut next = 1;
    match fs::read_dir(dir) {
        Ok(entries) => {
            for entry in entries {
                let entry = entry.map_err(|error| Error::io(dir, error))?;
                let path = entry.path();
                if path.extension().and_then(|extension| extension.to_str()) != Some("md") {
                    continue;
                }
                let number = path
                    .file_stem()
                    .and_then(|stem| stem.to_str())
                    .and_then(|stem| stem.parse::<u32>().ok());
                if let Some(number) = number {
                    next = next.max(number.saturating_add(1));
                }
            }
        }
        Err(error) if error.kind() == ErrorKind::NotFound => {}
        Err(error) => return Err(Error::io(dir, error)),
    }
    Ok(next)
}

/// One row of `run.md`'s log table.
pub(crate) fn row_line(
    step: &str,
    task: Option<u32>,
    attempt: u32,
    outcome: &str,
    at: &str,
) -> String {
    let task_cell = task.map_or_else(|| "-".to_owned(), |number| format!("{number:02}"));
    format!("| {step} | {task_cell} | {attempt} | {outcome} | {at} |\n")
}

/// An RFC 3339 UTC timestamp with second precision, with no date dependency.
///
/// The app's host records when a run started and finished with it, so the app
/// and `run.md` speak the same timestamp dialect.
pub fn timestamp(now: SystemTime) -> String {
    let seconds = now.duration_since(UNIX_EPOCH).unwrap_or_default().as_secs() as i64;
    let days = seconds.div_euclid(86_400);
    let seconds_of_day = seconds.rem_euclid(86_400);
    let (year, month, day) = civil_from_days(days);
    let hour = seconds_of_day / 3_600;
    let minute = (seconds_of_day % 3_600) / 60;
    let second = seconds_of_day % 60;
    format!("{year:04}-{month:02}-{day:02}T{hour:02}:{minute:02}:{second:02}Z")
}

/// Seconds since the Unix epoch from an RFC 3339 UTC timestamp with second
/// precision, the dialect [`timestamp`] writes. Anything else is `None`.
pub(crate) fn stamp_seconds(stamp: &str) -> Option<i64> {
    let (date, rest) = stamp.trim().split_once('T')?;
    let rest = rest.strip_suffix('Z').unwrap_or(rest);
    let mut date = date.split('-');
    let year: i64 = date.next()?.parse().ok()?;
    let month: i64 = date.next()?.parse().ok()?;
    let day: i64 = date.next()?.parse().ok()?;
    if date.next().is_some() || !(1..=12).contains(&month) || !(1..=31).contains(&day) {
        return None;
    }
    let mut clock = rest.split(':');
    let hour: i64 = clock.next()?.parse().ok()?;
    let minute: i64 = clock.next()?.parse().ok()?;
    let second: i64 = clock.next()?.parse().ok()?;
    if clock.next().is_some()
        || !(0..24).contains(&hour)
        || !(0..60).contains(&minute)
        || !(0..61).contains(&second)
    {
        return None;
    }
    Some(days_from_civil(year, month, day) * 86_400 + hour * 3_600 + minute * 60 + second)
}

/// Days since 1970-01-01 for a civil date (Howard Hinnant's inverse of
/// [`civil_from_days`], so a written timestamp reads back to the same day).
fn days_from_civil(year: i64, month: i64, day: i64) -> i64 {
    let y = year - if month <= 2 { 1 } else { 0 };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let month_prime = month + if month > 2 { -3 } else { 9 };
    let doy = (153 * month_prime + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// The civil date for a count of days since 1970-01-01 (Howard Hinnant's
/// `civil_from_days`).
///
/// `shifted` moves the epoch to 0000-03-01, the start of a 400-year era of
/// 146 097 days; `era` is which era the day lands in, rounded down — which for
/// a negative `shifted` is why the branch subtracts one less than a full era
/// (`146_096`, not `146_097`) before dividing: Rust's integer division
/// truncates toward zero, so a negative quotient needs that nudge to floor.
/// The subtraction is not a stray `+ 1`: it is `-(146_097 - 1)`, and dropping
/// the one would make `era` round the wrong way for a `shifted` of
/// `-146_098` — the first day of the era before the epoch — where the answer
/// is `-2` and truncation alone says `-1`. (Guarding `day_of_era` instead
/// would push the correction into the month arithmetic, where February's
/// length depends on the year.) `day_of_era` is then always in `0..146_097`.
///
/// The era's months start in March, which is what lets February — the month
/// whose length is the leap rule — sit at the *end* of the year and need no
/// special case in the arithmetic. `month_prime` therefore counts from March,
/// and the final branch shifts the year forward for January and February: an
/// era year that began in March reaches its January in the *next* civil year,
/// so those two months need `year + 1`. That `+ 1` is the era layout's own
/// consequence, not a correction for a mistake: without it, day 0 would
/// render as 1969-01-01 instead of 1970-01-01.
pub(crate) fn civil_from_days(days: i64) -> (i64, u32, u32) {
    let shifted = days + 719_468;
    let era = if shifted >= 0 {
        shifted
    } else {
        // -( (-shifted).div_euclid(146_097) )
        shifted - 146_096
    } / 146_097;
    let day_of_era = (shifted - era * 146_097) as u32;
    let year_of_era =
        (day_of_era - day_of_era / 1_460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let year = year_of_era as i64 + era * 400;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let month_prime = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * month_prime + 2) / 5 + 1;
    let month = if month_prime < 10 {
        month_prime + 3
    } else {
        month_prime - 9
    };
    (if month <= 2 { year + 1 } else { year }, month, day)
}

/// The open question files as they stand, for telling one attempt's ask from a
/// stale file an earlier attempt or run left behind.
pub(crate) fn snapshot_questions(issue: &Path) -> BTreeMap<PathBuf, Vec<u8>> {
    let mut snapshot = BTreeMap::new();
    let Ok(entries) = fs::read_dir(issue.join("questions")) else {
        return snapshot;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.extension().and_then(|extension| extension.to_str()) != Some("md") {
            continue;
        }
        if let Ok(bytes) = fs::read(&path) {
            snapshot.insert(path, bytes);
        }
    }
    snapshot
}

impl<H: Harness + Send + 'static> Runner<H> {
    /// The open question this attempt asked, ignoring a file that stood open
    /// before the attempt and was not changed by it.
    pub(crate) fn open_question_from(
        &self,
        step: &Step,
        task: Option<&Task>,
        before: Option<&BTreeMap<PathBuf, Vec<u8>>>,
    ) -> Result<Option<PathBuf>> {
        let Some(path) = self.open_question(step, task)? else {
            return Ok(None);
        };
        let Some(before) = before else {
            return Ok(Some(path));
        };
        let Some(old) = before.get(&path) else {
            return Ok(Some(path));
        };
        let Ok(current) = fs::read(&path) else {
            return Ok(Some(path));
        };
        if &current == old {
            // Unchanged since before the attempt: not this attempt's ask.
            return Ok(None);
        }
        Ok(Some(path))
    }

    /// Whether the file name belongs to `step`'s harness ask protocol.
    fn harness_ask_name_matches(step: &Step, task: Option<&Task>, path: &Path) -> bool {
        let Some(name) = path.file_name().and_then(|name| name.to_str()) else {
            return false;
        };
        let generic = question_file_name(step, None);
        if name == generic {
            return true;
        }
        match task {
            Some(task) => name == question_file_name(step, Some(task)),
            None => {
                let prefix = format!("ask-{}-task-", step.id);
                name.strip_prefix(&prefix)
                    .and_then(|rest| rest.strip_suffix(".md"))
                    .is_some_and(|number| number.parse::<u32>().is_ok())
            }
        }
    }

    /// Whether the run's recorded `waiting_question` binding governs this
    /// step and task.
    ///
    /// The record has one run-level binding. A file whose `asked_by` names
    /// another step belongs to that wait, so this step keeps the legacy
    /// newest-file rule; a binding whose file is gone, malformed or names this
    /// step is authoritative and never falls back to a newest file.
    pub(crate) fn binding_applies_to(&self, step: &Step, task: Option<&Task>) -> bool {
        let Some(relative) = self.waiting_question.as_deref() else {
            return false;
        };
        let Some(path) = resolve_inside_issue(&self.issue, relative) else {
            // An unreadable or traversing recorded path is a broken binding:
            // read nothing from the folder rather than falling back to a file
            // a session could have planted.
            return true;
        };
        match Document::read(&path) {
            Ok(document) => self.binding_document_matches(step, task, &document),
            Err(_) => match step.kind {
                StepKind::Question => true,
                StepKind::Harness => Self::harness_ask_name_matches(step, task, &path),
                _ => false,
            },
        }
    }

    /// Whether a question document belongs to this step and task.
    fn binding_document_matches(
        &self,
        step: &Step,
        task: Option<&Task>,
        document: &Document,
    ) -> bool {
        if document.front.get("asked_by").map(str::trim) != Some(step.id.as_str()) {
            return false;
        }
        if let Some(task) = task {
            let number = format!("{:02}", task.number);
            match document.front.get("task").map(str::trim) {
                Some(value) if value == number => {}
                Some(_) => return false,
                None if step.kind == StepKind::Harness => {}
                None => return false,
            }
        }
        true
    }

    /// Whether the bound file carries the nonce the record requires.
    ///
    /// A legacy binding without a recorded nonce only binds the path.
    fn question_nonce_matches(&self, document: &Document) -> bool {
        match self
            .waiting_nonce
            .as_deref()
            .map(str::trim)
            .filter(|nonce| !nonce.is_empty())
        {
            Some(expected) => document.front.get("nonce").map(str::trim) == Some(expected),
            None => true,
        }
    }

    /// The question file this step should read while a binding governs it.
    fn bound_question_path(&self) -> Option<PathBuf> {
        let relative = self.waiting_question.as_deref()?;
        resolve_inside_issue(&self.issue, relative)
    }

    /// The newest question for this step and task, if that newest file is
    /// `state: answered`.
    ///
    /// When the record binds a waiting question (ADR-0031), only that path is
    /// read, and it must carry the recorded nonce: another, newer or copied
    /// answered file is ignored. A legacy record without the binding keeps the
    /// newest-file rule.
    pub(crate) fn answered_question(
        &self,
        step: &Step,
        task: Option<&Task>,
    ) -> Result<Option<PathBuf>> {
        if self.binding_applies_to(step, task) {
            let Some(path) = self.bound_question_path() else {
                return Ok(None);
            };
            let Ok(document) = Document::read(&path) else {
                return Ok(None);
            };
            if document.front.get("state").map(str::trim) != Some("answered") {
                return Ok(None);
            }
            if !self.binding_document_matches(step, task, &document)
                || !self.question_nonce_matches(&document)
            {
                return Ok(None);
            }
            return Ok(Some(path));
        }
        let Some(path) = self.question_paths(step, task)?.into_iter().next() else {
            return Ok(None);
        };
        let document = Document::read(&path)?;
        Ok((document.front.get("state") == Some("answered")).then_some(path))
    }

    /// The newest answered question for this step and task, only when the
    /// record shows that this run was waiting on that question.
    ///
    /// A session shares the issue folder, so an unattended `state: answered`
    /// file left behind by an earlier attempt or planted before the step runs
    /// is not a person's answer. The engine records a `waiting` row when it
    /// opens a question or accepts one from a harness; only an answer that
    /// follows that record is acted on.
    pub(crate) fn answered_waiting_question(
        &self,
        step: &Step,
        task: Option<&Task>,
    ) -> Result<Option<PathBuf>> {
        let Some(row) = self.newest_row(&step.id, task.map(|task| task.number)) else {
            return Ok(None);
        };
        if row.outcome != "waiting" {
            // A refused answer blocked this question after the run recorded
            // the wait and reopened the file. The repair names that same file
            // and `run.md` still binds it (`waiting_question` + `waiting_nonce`),
            // so a correction written back into it with the matching nonce is
            // still this run's answer — never a file planted before any ask.
            let bound_nonce = self
                .waiting_nonce
                .as_deref()
                .map(str::trim)
                .is_some_and(|nonce| !nonce.is_empty());
            if row.outcome != "blocked" || !bound_nonce || !self.binding_applies_to(step, task) {
                return Ok(None);
            }
        }
        self.answered_question(step, task)
    }

    /// Mark the newest answered question for this step consumed.
    ///
    /// The prompt reads a `consumed` question back as one of the step's inputs;
    /// the state is also what stops the same answer steering a second session.
    pub(crate) fn consume_answer(
        &mut self,
        step: &Step,
        task: Option<&Task>,
    ) -> Result<Option<PathBuf>> {
        let Some(path) = self.answered_waiting_question(step, task)? else {
            return Ok(None);
        };
        self.mark_question_consumed(&path)?;
        Ok(Some(path))
    }

    /// Mark one question file consumed, once the engine has acted on its
    /// answer. The `consumed` word is what makes a later round ask again
    /// instead of reusing the same approval.
    pub(crate) fn mark_question_consumed(&mut self, path: &Path) -> Result<()> {
        let mut document = Document::read(path)?;
        document.front.set("state", "consumed");
        document.write_atomic(path)?;
        // The binding was for this answer; once the engine has acted on it,
        // the next wait binds a fresh question and nonce.
        let bound = self
            .bound_question_path()
            .is_some_and(|recorded| recorded == path);
        if bound {
            self.waiting_question = None;
            self.waiting_nonce = None;
        }
        Ok(())
    }

    /// Reopen a question whose answer was refused, keeping its nonce and the
    /// run's `waiting_question`/`waiting_nonce` binding so a person editing the
    /// file named by the repair (or the CLI `answer` verb) is read on resume.
    pub(crate) fn reopen_question_for_answer(&self, path: &Path) -> Result<()> {
        let mut document = Document::read(path)?;
        document.front.set("state", "open");
        document.front.remove("answer");
        document.write_atomic(path)
    }

    /// The newest question for this step and task that is still open.
    ///
    /// This is how a run that found an unanswered question waits on it instead
    /// of asking it again.
    pub(crate) fn open_question(
        &self,
        step: &Step,
        task: Option<&Task>,
    ) -> Result<Option<PathBuf>> {
        self.question_in_state(step, task, "open")
    }

    /// The question a harness session stopped on, if this run recorded the
    /// wait.
    ///
    /// The `waiting` row is the guard against a stale question file: an older
    /// run may have left one open, and it must not stop a run that never asked
    /// it. A question step has its own `pending_questions` set; this is the
    /// harness step's equivalent (ADR-0025).
    pub(crate) fn session_waiting(
        &self,
        step: &Step,
        task: Option<&Task>,
    ) -> Result<Option<PathBuf>> {
        if step.kind != StepKind::Harness {
            return Ok(None);
        }
        let Some(row) = self.newest_row(&step.id, task.map(|task| task.number)) else {
            return Ok(None);
        };
        if row.outcome != "waiting" {
            return Ok(None);
        }
        // A malformed ask file is not a question this run can wait on. Let the
        // step become runnable again; the attempt's `open_question_from` then
        // refuses the file with a repair naming it, instead of the engine
        // erroring out of the scheduler's candidate filter.
        match self.open_question(step, task) {
            Ok(path) => Ok(path),
            Err(_) => Ok(None),
        }
    }

    /// The first question any harness session of this run is waiting on.
    pub(crate) fn waiting_session_question(&self, issue: &Issue) -> Result<Option<PathBuf>> {
        for step in self
            .workflow
            .enabled_steps()
            .filter(|step| step.kind == StepKind::Harness)
        {
            if step.per_task {
                for task in issue.tasks() {
                    if task.status.is_resolved() {
                        continue;
                    }
                    if let Some(path) = self.session_waiting(step, Some(task))? {
                        return Ok(Some(path));
                    }
                }
            } else if let Some(path) = self.session_waiting(step, None)? {
                return Ok(Some(path));
            }
        }
        Ok(None)
    }

    /// The newest log row for one step and task.
    pub(crate) fn newest_row(&self, step: &str, task: Option<u32>) -> Option<LogRow> {
        self.rows
            .iter()
            .rev()
            .filter_map(|line| LogRow::parse(line))
            .find(|row| row.step == step && row.task == task)
    }

    /// The questions for this step and task, newest first.
    ///
    /// A question step's engine-owned files are numbered `NN.md`; ordering
    /// them by number keeps `100.md` newer than `99.md`, and ignoring non-
    /// numeric names keeps a session from planting a lexicographically "newer"
    /// file beside the one the engine wrote.
    ///
    /// A harness step's question is the file its prompt named
    /// (`ask-<step>.md`, or `ask-<step>-task-NN.md` per task). Only those names
    /// are candidates for it: a numeric `questions/NN.md` is the engine's own
    /// question-step protocol and can never outrank the ask the prompt named.
    fn question_paths(&self, step: &Step, task: Option<&Task>) -> Result<Vec<PathBuf>> {
        if step.kind == StepKind::Harness {
            return self.harness_question_paths(step, task);
        }
        let dir = self.issue.join("questions");
        let entries = match fs::read_dir(&dir) {
            Ok(entries) => entries,
            Err(error) if error.kind() == ErrorKind::NotFound => return Ok(Vec::new()),
            Err(error) => return Err(Error::io(&dir, error)),
        };
        let mut paths: Vec<(PathBuf, Option<u32>)> = Vec::new();
        for entry in entries {
            let entry = entry.map_err(|error| Error::io(&dir, error))?;
            let path = entry.path();
            if path.extension().and_then(|extension| extension.to_str()) != Some("md") {
                continue;
            }
            let number = path
                .file_stem()
                .and_then(|stem| stem.to_str())
                .and_then(|stem| stem.parse::<u32>().ok());
            if number.is_none() {
                continue;
            }
            paths.push((path, number));
        }
        paths.sort_by(|left, right| right.1.cmp(&left.1).then_with(|| right.0.cmp(&left.0)));
        let mut matching = Vec::new();
        for (path, _) in paths {
            let document = Document::read(&path)?;
            if document.front.get("asked_by") != Some(step.id.as_str()) {
                continue;
            }
            if let Some(task) = task {
                let number = format!("{:02}", task.number);
                let names_task = document.front.get("task") == Some(number.as_str());
                if !names_task {
                    continue;
                }
            }
            matching.push(path);
        }
        Ok(matching)
    }

    /// The ask-protocol question files for a harness step, in a deterministic
    /// order.
    ///
    /// The prompt names one path per attempt — `ask-<step>.md` or, for a
    /// per-task attempt, `ask-<step>-task-NN.md` — so those names are the only
    /// candidates. A per-task ask may instead be written in the generic file
    /// with a matching `task:` field; the prompt-named per-task file comes
    /// first. Every candidate that exists must carry the protocol's front
    /// matter, or the step fails with a repair naming the file and the defect.
    fn harness_question_paths(&self, step: &Step, task: Option<&Task>) -> Result<Vec<PathBuf>> {
        let dir = self.issue.join("questions");
        let generic = dir.join(question_file_name(step, None));
        let mut candidates: Vec<(PathBuf, bool)> = Vec::new();
        if step.per_task {
            match task {
                Some(task) => {
                    // The prompt-named per-task file is the real ask; the
                    // generic name is accepted only for a front matter `task:`.
                    candidates.push((dir.join(question_file_name(step, Some(task))), true));
                    candidates.push((generic, false));
                }
                None => {
                    // No task context: every task ask file is a candidate, in
                    // task-number order (then name), never `read_dir` order.
                    let prefix = format!("ask-{}-task-", step.id);
                    let mut found: Vec<(Option<u32>, PathBuf)> = Vec::new();
                    match fs::read_dir(&dir) {
                        Ok(entries) => {
                            for entry in entries {
                                let entry = entry.map_err(|error| Error::io(&dir, error))?;
                                let path = entry.path();
                                let name = path
                                    .file_name()
                                    .and_then(|name| name.to_str())
                                    .unwrap_or_default()
                                    .to_owned();
                                let Some(middle) = name
                                    .strip_prefix(&prefix)
                                    .and_then(|rest| rest.strip_suffix(".md"))
                                else {
                                    continue;
                                };
                                let number = middle.parse::<u32>().ok();
                                found.push((number, path));
                            }
                        }
                        Err(error) if error.kind() == ErrorKind::NotFound => {}
                        Err(error) => return Err(Error::io(&dir, error)),
                    }
                    found.sort_by(|left, right| {
                        right.0.cmp(&left.0).then_with(|| right.1.cmp(&left.1))
                    });
                    candidates.extend(found.into_iter().map(|(_, path)| (path, true)));
                    candidates.push((generic, false));
                }
            }
        } else {
            candidates.push((generic, true));
        }

        let mut matching = Vec::new();
        for (path, prompt_named) in candidates {
            match fs::metadata(&path) {
                Ok(metadata) if metadata.is_file() => {}
                Ok(_) => continue,
                Err(error) if error.kind() == ErrorKind::NotFound => continue,
                Err(error) => return Err(Error::io(&path, error)),
            }
            let document = Document::read(&path)?;
            self.validate_ask(step, task, &path, &document)?;
            if let Some(task) = task {
                let front_task = document
                    .front
                    .get("task")
                    .map(str::trim)
                    .and_then(|value| value.parse::<u32>().ok());
                let names_task = front_task == Some(task.number) || (step.per_task && prompt_named);
                if !names_task {
                    continue;
                }
            }
            matching.push(path);
        }
        Ok(matching)
    }

    /// Refuse an ask file that does not carry the protocol's shape.
    ///
    /// The path is the one the prompt named, so a session that writes the file
    /// without the front matter the engine reads is a failed attempt whose
    /// repair names the file and the missing or wrong field — never a silent
    /// `Done`.
    fn validate_ask(
        &self,
        step: &Step,
        _task: Option<&Task>,
        path: &Path,
        document: &Document,
    ) -> Result<()> {
        let kind = document.front.get("kind").map(str::trim);
        if kind != Some("question") {
            let found = match kind {
                Some(value) => format!("`{value}`"),
                None => "missing".to_owned(),
            };
            return Err(Error::malformed_file(
                "question",
                path,
                format!("`kind` is {found}; expected `kind: question`"),
            ));
        }
        let asked_by = document.front.get("asked_by").map(str::trim);
        if asked_by != Some(step.id.as_str()) {
            let found = match asked_by {
                Some(value) => format!("`{value}`"),
                None => "missing".to_owned(),
            };
            return Err(Error::malformed_file(
                "question",
                path,
                format!("`asked_by` is {found}; expected `asked_by: {}`", step.id),
            ));
        }
        match document.front.get("state").map(str::trim) {
            Some("open" | "answered" | "consumed") => {}
            Some(other) => {
                return Err(Error::malformed_file(
                    "question",
                    path,
                    format!("`state` is `{other}`; expected `open`, `answered` or `consumed`"),
                ));
            }
            None => {
                return Err(Error::malformed_file(
                    "question",
                    path,
                    "missing `state:` (expected `open`, `answered` or `consumed`)",
                ));
            }
        }
        if step.per_task {
            match document.front.get("task").map(str::trim) {
                None | Some("") => {
                    return Err(Error::malformed_file(
                        "question",
                        path,
                        "missing `task:` for a per-task question",
                    ));
                }
                Some(value) if value.parse::<u32>().is_err() => {
                    return Err(Error::malformed_file(
                        "question",
                        path,
                        format!("`task` is `{value}`; expected a task number"),
                    ));
                }
                Some(_) => {}
            }
        }
        Ok(())
    }

    /// The newest question for this step and task whose `state:` is `state`.
    ///
    pub(crate) fn question_in_state(
        &self,
        step: &Step,
        task: Option<&Task>,
        state: &str,
    ) -> Result<Option<PathBuf>> {
        if self.binding_applies_to(step, task) {
            let Some(path) = self.bound_question_path() else {
                return Ok(None);
            };
            let Ok(document) = Document::read(&path) else {
                return Ok(None);
            };
            if !self.binding_document_matches(step, task, &document)
                || !self.question_nonce_matches(&document)
            {
                return Ok(None);
            }
            return Ok((document.front.get("state").map(str::trim) == Some(state)).then_some(path));
        }
        for path in self.question_paths(step, task)? {
            let document = Document::read(&path)?;
            if document.front.get("state") != Some(state) {
                continue;
            }
            return Ok(Some(path));
        }
        Ok(None)
    }

    /// The answer a question step's newest answered question carries.
    ///
    /// A question is the one step whose result is a person's word, and until
    /// this existed the engine only ever learned *that* it was answered, never
    /// what the answer was — so a question could stop a run but never steer it
    /// (ADR-0023). The answer is read from the file's `answer:` front matter,
    /// which is the field the CLI and the app's host both write.
    ///
    /// `None` means the step has not been answered yet, or the file carries no
    /// answer at all; either way no `answer_*` edge can fire.
    pub(crate) fn answer_of(&self, step: &Step, task: Option<&Task>) -> Result<Option<String>> {
        let Some(path) = self.answered_question(step, task)? else {
            return Ok(None);
        };
        let document = Document::read(&path)?;
        Ok(document
            .front
            .get("answer")
            .map(str::trim)
            .filter(|answer| !answer.is_empty())
            .map(str::to_owned))
    }

    /// What an answer to an approval question means.
    ///
    /// An approval's options are `yes, no`, and a person may type either word
    /// with any capitalisation or a trailing full stop, and may write a
    /// sentence around it (`yes, go ahead`). The first word is the answer; a
    /// word outside both vocabularies is not folded into "no": the run stops
    /// and names it, because letting it read as either approval or rejection
    /// would guess at the one decision a person was asked to make.
    pub(crate) fn answer_word(answer: &str) -> AnswerWord {
        let word = answer.trim().to_lowercase();
        // A rejection carries its detail after the word (`no: the API should
        // be async`). Punctuation is not part of the answer, so `no:`, `no,`
        // and `no.` all read as `no` and the words after it stay in the file
        // for the step the edge sends the work back to.
        let head = word
            .split(|character: char| {
                character.is_whitespace() || character == ',' || character == ';'
            })
            .next()
            .unwrap_or("")
            .trim_end_matches(|character: char| !character.is_alphanumeric());
        match head {
            "yes" | "y" | "true" | "approve" | "approved" => AnswerWord::Yes,
            "no" | "n" | "false" | "reject" | "rejected" => AnswerWord::No,
            _ => AnswerWord::Other,
        }
    }

    /// Record the question a harness session just asked as the run's bound
    /// wait, stamping the file with a fresh engine nonce (ADR-0031).
    pub(crate) fn adopt_question(
        &mut self,
        step: &Step,
        task: Option<&Task>,
        path: &Path,
    ) -> Result<()> {
        let relative = relative_inside_issue(&self.issue, path).ok_or_else(|| {
            Error::Run(format!(
                "the question file `{}` is outside the issue folder `{}`",
                path.display(),
                self.issue.display()
            ))
        })?;
        let mut document = Document::read(path)?;
        // Validate everything before touching the file: a failed adoption must
        // leave the on-disk ask exactly as the session wrote it, with no engine
        // nonce stamped onto an unbound file.
        self.validate_ask(step, task, path, &document)?;
        if document.front.get("asked_by").map(str::trim) != Some(step.id.as_str()) {
            return Err(Error::malformed_file(
                "question",
                path,
                format!("`asked_by` does not name step `{}`", step.id),
            ));
        }
        if let Some(task) = task
            && let Some(value) = document.front.get("task").map(str::trim)
            && value.parse::<u32>().ok() != Some(task.number)
        {
            return Err(Error::malformed_file(
                "question",
                path,
                format!("`task` is `{value}`, not task {:02}", task.number),
            ));
        }
        // The nonce is the engine's fresh value, never one the session chose:
        // overwrite whatever an ask file carried so the recorded binding is
        // the engine's own (ADR-0031).
        let nonce = fresh_nonce();
        document.front.set("nonce", nonce.clone());
        document.write_atomic(path)?;
        self.waiting_question = Some(relative);
        self.waiting_nonce = Some(nonce);
        Ok(())
    }

    /// Write an open question and return its path.
    ///
    /// The engine-authored file carries a fresh `nonce:`, and the run's
    /// `waiting_question`/`waiting_nonce` binding is set before the caller
    /// writes its `waiting` row (ADR-0031).
    pub(crate) fn write_question(&mut self, step: &Step, task: Option<&Task>) -> Result<PathBuf> {
        let dir = self.issue.join("questions");
        let number = next_number(&dir)?;
        let path = dir.join(format!("{number:02}.md"));
        let nonce = fresh_nonce();

        let shape = QuestionShape::of(step)?;
        let mut front = FrontMatter::new();
        front.set("kind", shape.ask.as_str());
        if let Some(options) = shape.options_line() {
            front.set("options", options);
        }
        front.set("asked_by", step.id.clone());
        if let Some(task) = task {
            front.set("task", format!("{:02}", task.number));
        }
        front.set("nonce", nonce.clone());
        front.set("state", "open");
        front.set("asked_at", timestamp(SystemTime::now()));

        let mut body = format!(
            "# Question {number:02}: {}\n\n\
             Step `{}` of workflow `{}` needs an answer before this run continues.\n",
            step.id, step.id, self.workflow.name
        );
        if let Some(task) = task {
            body.push_str(&format!(
                "\nIt concerns task {:02}: {}.\n",
                task.number, task.title
            ));
        }
        let guidance = match shape.ask {
            QuestionAsk::Approve => {
                "Answer `yes` or `no`; any other word stops the run for a person to look at."
                    .to_owned()
            }
            QuestionAsk::Select => format!(
                "Answer with exactly one of: {}. Write the option itself in `answer:`; any \
                 other answer stops the run for a person to look at.",
                shape.options_list()
            ),
            QuestionAsk::Multi => format!(
                "Answer with one or more of: {}, separated by commas in `answer:`; an empty, \
                 repeated or unknown option stops the run for a person to look at.",
                shape.options_list()
            ),
            QuestionAsk::Text => format!(
                "Answer with non-empty text in `answer:` (at most {MAX_TEXT_ANSWER_CHARS} \
                 characters); an empty answer stops the run for a person to look at."
            ),
        };
        body.push_str(&format!(
            "\nAn answer is written back into this file by warp-flow. {guidance}\n"
        ));

        Document::new(front, body).write_atomic(&path)?;
        let relative = relative_inside_issue(&self.issue, &path).ok_or_else(|| {
            Error::Run(format!(
                "the question file `{}` is outside the issue folder `{}`",
                path.display(),
                self.issue.display()
            ))
        })?;
        self.waiting_question = Some(relative);
        self.waiting_nonce = Some(nonce);
        Ok(path)
    }

    /// Write one harness session's record, best effort.
    ///
    /// A run must not fail because a finished session's transcript could not
    /// be stored; the record line is how a person finds out it was not.
    pub(crate) fn write_session(
        &mut self,
        step: &Step,
        task: Option<u32>,
        attempt: u32,
        history: u32,
        record: &SessionRecord,
    ) {
        if let Err(error) =
            crate::session::write_attempt(&self.issue, &step.id, task, attempt, history, record)
        {
            let line = format!(
                "session `{}` for `{}` could not be written: {error}",
                record.session, step.id
            );
            self.log_line(&line);
        }
    }

    /// Write one attempt's durable step evidence, best effort.
    ///
    /// The scheduler is the only writer; a failure is logged rather than
    /// turning a finished step into a failed one, as with a session write.
    pub(crate) fn write_evidence(
        &mut self,
        step: &Step,
        task: Option<u32>,
        attempt: u32,
        history: u32,
        outcome: &str,
        evidence: &AttemptEvidence,
    ) {
        if let Some(requested) = &evidence.agent_requested
            && evidence.agent_fallback.is_some()
        {
            let entry = format!("{}={requested}", step.id);
            if !self.agent_fallback.contains(&entry) {
                self.agent_fallback.push(entry);
            }
        }
        // A gate's full output is stored beside the attempt records as its own
        // artifact. It is written before the evidence so the evidence never
        // names a log file that was not created; a failed log write is logged
        // and the twenty-line tail stays the fallback.
        let mut full_log = None;
        let mut output_truncated = false;
        if let Some(output) = evidence
            .output_log
            .as_deref()
            .filter(|output| !output.trim().is_empty())
        {
            match StepEvidence::write_gate_log(
                &self.issue,
                &step.id,
                task,
                history,
                output,
                evidence.output_truncated,
            ) {
                Ok(_) => {
                    full_log = Some(StepEvidence::gate_log_relative(&step.id, task, history));
                    output_truncated = evidence.output_truncated;
                }
                Err(error) => {
                    let line = format!(
                        "full gate log for `{}` could not be written: {error}",
                        step.id
                    );
                    self.log_line(&line);
                }
            }
        }
        let record = StepEvidence {
            step: step.id.clone(),
            task,
            kind: step_kind_word(step.kind).to_owned(),
            attempt,
            round: Some(history),
            outcome: outcome.to_owned(),
            started: evidence.started.clone(),
            finished: evidence.finished.clone(),
            duration_ms: evidence.duration_ms,
            waited_ms: evidence.waited_ms,
            command: evidence.command.clone(),
            exit_code: evidence.exit_code,
            session: evidence.session.clone(),
            agent: evidence.agent.clone(),
            agent_requested: evidence.agent_requested.clone(),
            agent_fallback: evidence.agent_fallback.clone(),
            commit: evidence.commit.clone(),
            output: evidence.output.clone(),
            full_log,
            output_truncated,
            progress_status: None,
            progress_at: None,
        };
        if let Err(error) = record.write_attempt(&self.issue, history) {
            let line = format!(
                "step evidence for `{}` could not be written: {error}",
                step.id
            );
            self.log_line(&line);
        }
    }

    /// Keep this attempt's copy of a produced artifact, best effort.
    ///
    /// The newest file stays at the artifact's own path; the copy under
    /// `attempts/` is written only when this attempt changed the file, so a
    /// failed attempt that never rewrote it cannot relabel an older artifact.
    pub(crate) fn archive_artifact(
        &mut self,
        step: &Step,
        task: Option<u32>,
        history: u32,
        before: Option<&str>,
    ) {
        let Some(name) = artifact_name_for(step, task) else {
            return;
        };
        if let Err(error) = crate::evidence::archive_produced(&self.issue, &name, history, before) {
            let line = format!(
                "attempt artifact for `{}` could not be written: {error}",
                step.id
            );
            self.log_line(&line);
        }
    }

    /// The 1-based history number of the attempt about to be recorded.
    pub(crate) fn next_history_attempt(&self, step: &str, task: Option<u32>) -> u32 {
        crate::evidence::attempt_high_water(&self.issue, step, task) + 1
    }

    /// The durable round identity for an attempt of `step`/`task`.
    ///
    /// The round is the number under `attempts/` (`<name>-a<N>.md`) and counts
    /// every attempt of that step and task over the whole run, including edge
    /// rounds that leave the window attempt whole. When the attempt's evidence
    /// has not been archived yet, `attempt` is the best available identity, so
    /// the higher of the two is used and a record never shows round 0.
    pub(crate) fn durable_round(&self, step: &str, task: Option<u32>, attempt: u32) -> u32 {
        crate::evidence::attempt_high_water(&self.issue, step, task)
            .max(attempt)
            .max(1)
    }

    /// Write one repair record and return its path.
    ///
    /// A repair is the bounded reaction to a failed attempt: the step, the
    /// task, the durable round, the window attempt and the word for how it
    /// failed, with the failure's summary in the body and its detail in a
    /// fenced block. Its number is the folder's next free one, so repairs read
    /// in the order a person would want them. The failure text is redacted
    /// before it is stored: a gate's tail or a session's error can carry a
    /// secret that must not be committed with the issue folder.
    pub(crate) fn write_repair(
        &self,
        step: &Step,
        task: Option<&Task>,
        attempt: u32,
        failure: &Failure,
    ) -> Result<PathBuf> {
        let round = self.durable_round(&step.id, task.map(|task| task.number), attempt);
        self.write_repair_round(step, task, attempt, round, failure, None)
    }

    /// Write one repair record under an explicit durable round and, when the
    /// repair records a rework edge's trigger, the edge's round budget.
    pub(crate) fn write_repair_round(
        &self,
        step: &Step,
        task: Option<&Task>,
        attempt: u32,
        round: u32,
        failure: &Failure,
        edge_budget: Option<u32>,
    ) -> Result<PathBuf> {
        let dir = self.issue.join("repairs");
        let number = next_number(&dir)?;
        let path = dir.join(format!("{number:02}.md"));

        let mut front = FrontMatter::new();
        front.set("step", step.id.clone());
        if let Some(task) = task {
            front.set("task", format!("{:02}", task.number));
        }
        front.set("round", round.to_string());
        if let Some(budget) = edge_budget {
            front.set("round_of", budget.to_string());
        }
        front.set("attempt", attempt.to_string());
        front.set("of", self.max_attempts.to_string());
        front.set("outcome", failure.outcome.as_str());
        front.set("at", timestamp(SystemTime::now()));

        let summary = crate::redact::redact(failure.summary.trim());
        let detail = failure
            .detail
            .as_deref()
            .filter(|line| !line.is_empty())
            .map(crate::redact::redact);
        let round_label = match edge_budget {
            Some(budget) => format!("round {round} of {budget}"),
            None => format!("round {round}"),
        };
        let mut body = format!(
            "# Repair {number:02}: {} ({round_label}, attempt {attempt} of {})\n\n{summary}\n",
            step.id, self.max_attempts
        );
        if let Some(detail) = detail.as_deref() {
            body.push_str("\n~~~\n");
            body.push_str(detail);
            body.push_str("\n~~~\n");
        }

        Document::new(front, body).write_atomic(&path)?;
        Ok(path)
    }

    /// Append one attempt to the log table and write `run.md`.
    ///
    /// The row's third column is the durable identity of the attempt: for
    /// every step except a question it is the round number under `attempts/`
    /// (counting edge rounds over the whole run, never reset by a send-back),
    /// so a row joins the evidence, session and repair records it belongs to.
    /// A question step's rows keep the answer-window number its protocol has
    /// always written; its evidence still carries the durable round.
    pub(crate) fn record_row(
        &mut self,
        step: &Step,
        task: Option<&Task>,
        attempt: u32,
        outcome: &str,
    ) -> Result<()> {
        let identity = if step.kind == StepKind::Question {
            attempt
        } else {
            self.durable_round(&step.id, task.map(|task| task.number), attempt)
        };
        self.record_row_round(step, task, identity, outcome)
    }

    /// Append one row whose identity is an explicit durable round (or window
    /// attempt), and write `run.md`.
    ///
    /// The log's third column is the row's durable identity: a step's attempt
    /// or the round an edge took, never a number that resets on a send-back.
    pub(crate) fn record_row_round(
        &mut self,
        step: &Step,
        task: Option<&Task>,
        round: u32,
        outcome: &str,
    ) -> Result<()> {
        let at = timestamp(SystemTime::now());
        self.rows.push(row_line(
            &step.id,
            task.map(|task| task.number),
            round,
            outcome,
            &at,
        ));
        self.write_run()
    }

    /// Drop one job from `run.md`'s `running:` list, once its report landed.
    ///
    /// `running:` is the record of what is *in flight*, so a job leaves it the
    /// moment it reports — not when the last job of the pass does. A per-task
    /// step with five tasks would otherwise keep naming four finished ones
    /// while the fifth worked, which is the opposite of what the field means.
    ///
    /// The list keeps its dispatch order, so the jobs still working read in the
    /// order they were started.
    pub(crate) fn clear_running(&mut self, step: &str, task: Option<u32>) {
        let label = running_label(step, task);
        let Some(list) = self.current_step.clone() else {
            return;
        };
        let kept: Vec<&str> = list
            .split(',')
            .map(str::trim)
            .filter(|entry| *entry != label)
            .collect();
        self.current_step = (!kept.is_empty()).then(|| kept.join(", "));
    }

    /// Write `run.md` from the front matter, the log table and the stop note.
    pub(crate) fn write_run(&self) -> Result<()> {
        let mut front = FrontMatter::new();
        front.set("issue", self.issue_name());
        front.set("workflow", self.workflow.name.clone());
        front.set("revision", self.workflow.revision.to_string());
        // The flow's agent policy this run pinned: the agent id and the
        // revision written with the flow. Absent for a flow without isolation.
        if let Some(policy) = &self.policy {
            front.set("policy", format!("{}@{}", policy.agent, policy.revision));
        }
        // The pin's integrity digests (ADR-0031): the pinned graph's bytes and
        // the pinned policy's content hash. A legacy record without them gains
        // them at its next engine write.
        if let Some(hash) = &self.pin_hash {
            front.set(crate::prepare::PIN_HASH_KEY, hash.clone());
        }
        if let Some(hash) = &self.policy_hash {
            front.set(crate::prepare::POLICY_HASH_KEY, hash.clone());
        }
        if !self.agent_fallback.is_empty() {
            front.set(AGENT_FALLBACK_KEY, self.agent_fallback.join(", "));
        }
        // The run's effective attempt budget is part of the record (D5): every
        // write preserves it, and a repair's `of:` is this same number.
        front.set("max_attempts", self.max_attempts.to_string());
        // While the closing commit is owed, the record is not closed: the
        // status word says it is still closing, so the CLI and app never
        // present it as finished (ADR-0032). A record whose closing commit
        // succeeded clears the marker and writes `done` on the second pass.
        let status_word = if self.pending_commit == Some(PendingCommit::Done) {
            PENDING_CLOSE_STATUS
        } else {
            self.status.as_str()
        };
        front.set("status", status_word);
        if let Some(pending) = self.pending_commit {
            front.set(PENDING_COMMIT_KEY, pending.as_str());
        }
        if let Some(question) = &self.waiting_question {
            front.set(WAITING_QUESTION_KEY, question.clone());
        }
        if let Some(nonce) = &self.waiting_nonce {
            front.set(WAITING_NONCE_KEY, nonce.clone());
        }
        if self.held_result {
            front.set(HELD_RESULT_KEY, "true");
        }
        // The door being unavailable is a wait on the environment, not a
        // question or a failed step: the app shows it as a warning rather
        // than as waiting on a person (ADR-0011).
        if self.door_wait && self.status == RunStatus::Waiting {
            front.set(WAITING_FOR_KEY, WAITING_FOR_WARP_AGENT);
        }
        // `running:` names every step in flight, comma separated. It replaced
        // `step:` when a run could have more than one: a single field could
        // only ever name one of them, and a screen reading it would show a
        // parallel run as if it were serial. A `Paused` record has nothing in
        // flight (its `current_step` is only the resume position), so it never
        // writes `running:`. `FrontMatter` is built fresh above, so no stale
        // key survives from an earlier write.
        if self.status != RunStatus::Paused
            && let Some(step) = &self.current_step
        {
            front.set("running", step.clone());
        } else if self.status == RunStatus::Paused
            && let Some(step) = &self.current_step
        {
            // A paused run records where it resumes without claiming an in-flight
            // `running:` step to liveness readers.
            front.set("paused_at", step.clone());
        }
        if !self.retried.is_empty() {
            front.set("retried", self.retried.join(", "));
        }
        if !self.restarted.is_empty() {
            front.set(RESTARTED_KEY, self.restarted.join(", "));
        }
        if !self.restored.is_empty() {
            front.set(RESTORED_KEY, self.restored.join(", "));
        }
        if !self.task_windows.is_empty() {
            front.set(TASK_WINDOWS_KEY, format_task_windows(&self.task_windows));
        }
        if !self.step_windows.is_empty() {
            front.set(STEP_WINDOWS_KEY, format_step_windows(&self.step_windows));
        }
        if self.edge_floor > 0 {
            front.set("attempt_window", self.edge_floor.to_string());
        }
        front.set("started", self.started.clone());
        front.set("updated", timestamp(SystemTime::now()));

        let mut body = format!("# Run: {}\n\n", self.workflow.name);
        body.push_str(&format!("**Issue:** `{}`\n", self.issue.display()));
        body.push_str(&format!(
            "**Workflow:** `{}` revision {}\n",
            self.workflow.name, self.workflow.revision
        ));
        // A record note outlives the step that wrote it: it says something
        // about this run's record itself (the issue folder is outside the
        // repository, so `main` never receives it), not about the step's work.
        for note in &self.record {
            body.push_str(&format!("**Record:** {}\n", crate::redact::redact(note)));
        }
        body.push('\n');
        body.push_str("## Log\n\n| Step | Task | Attempt | Outcome | At |\n");
        body.push_str("| --- | --- | --- | --- | --- |\n");
        for row in &self.rows {
            body.push_str(row);
        }
        if let Some(note) = &self.note {
            body.push_str(&format!(
                "\n**Run stopped:** {}\n",
                crate::redact::redact(note)
            ));
        }

        Document::new(front, body).write_atomic(self.issue.join("run.md"))
    }

    /// The issue folder's last path segment, for `run.md`.
    pub(crate) fn issue_name(&self) -> String {
        self.issue.file_name().map_or_else(
            || self.issue.display().to_string(),
            |name| name.to_string_lossy().into_owned(),
        )
    }
}

/// The protocol word for a step kind, for an evidence file's `kind:` field.
pub(crate) fn step_kind_word(kind: StepKind) -> &'static str {
    match kind {
        StepKind::Harness => "harness",
        StepKind::Gate => "gate",
        StepKind::Merge => "merge",
        StepKind::Question => "question",
        StepKind::Summary => "summary",
        StepKind::Cleanup => "cleanup",
    }
}

#[cfg(test)]
pub(crate) mod tests;
