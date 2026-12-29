//! The pure model for the Changes desk: task-rail cards, selection fallback and
//! empty states.
//!
//! A card is built from the run's real scanned tasks ([`Run::task_rows`]), the
//! foundation progress reading ([`Run::task_progress`]) and the per-task stats
//! the screen loads through `task_read`. A missing stat is `None` and renders
//! as `—`; nothing here invents a file count, a diffstat or a task state. The
//! module has no UI or filesystem dependency: the screen passes in the scanned
//! run and whatever stats have landed so far.

use std::collections::BTreeMap;
use std::path::PathBuf;

use warp_flow_core::artifact::Status;
use warp_flow_core::diff::TaskDiff;
use warp_flow_core::graph::{Step, StepKind, Trigger};

use crate::host::{
    ApproveHeldResultEligibility, RequestChangesEligibility, RerunFromStepEligibility,
    RestartFromCodeEligibility, RestoreLastGoodEligibility, ReviewEligibility, SkipTaskEligibility,
};
use crate::store::{Question, Run, RunState, StepState, TaskProgress, TaskRow};

/// The honest explanation of the review restrictions that follow a merge.
///
/// Once any task's merge has started or landed, the pinned run cannot un-merge
/// `main`; the engine refuses the three code-resetting review actions for the
/// rest of the run. A new run (with a flow that has the edge/step the run
/// lacks) is the way to do more work. Every surface says this before a click.
pub const POST_MERGE_LIMIT: &str = "Once any task merge starts or lands, Request changes, \
    Restart from code and Restore last good are refused for the rest of this run; a new run \
    is needed for more work on main.";

// ---- the review delta, findings and attempt comparison --------------------

/// The review-delta banner's reading of the real record.
///
/// It comes from the newest archived review artifact under `attempts/` (the
/// same `attempts/review-NN-a<round>.md` the engine's review prompt reads) and
/// the task's recorded branch. Nothing here guesses a reviewed commit or a
/// commit count: a missing `HEAD:` line, a commit that is not a commit, an
/// ancestor test that fails and a missing branch each get their own sentence.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ReviewDelta {
    /// The pinned flow could not be read.
    NoWorkflow { reason: String },
    /// The pinned flow has no per-task review step.
    NoReviewStep,
    /// The review step declares no artifact to archive.
    NoArtifact { step: String },
    /// No archived review round exists under `attempts/` yet.
    NoArchive { step: String },
    /// The newest archive exists but could not be read.
    Unreadable {
        step: String,
        round: u32,
        archive: String,
        reason: String,
    },
    /// The newest archive records no `HEAD:` line.
    MissingHead {
        step: String,
        round: u32,
        archive: String,
    },
    /// The archive's `HEAD:` names a commit this repository does not have.
    MissingCommit {
        step: String,
        round: u32,
        archive: String,
        head: String,
    },
    /// The task records no branch to compare against.
    NoBranch {
        step: String,
        round: u32,
        archive: String,
        head: String,
    },
    /// The recorded branch no longer exists.
    BranchGone {
        step: String,
        round: u32,
        archive: String,
        head: String,
        branch: String,
    },
    /// The reviewed commit is not an ancestor of the branch tip.
    NotAncestor {
        step: String,
        round: u32,
        archive: String,
        head: String,
        branch: String,
    },
    /// The commit count could not be read from git.
    CannotCount {
        step: String,
        round: u32,
        archive: String,
        head: String,
        branch: String,
        reason: String,
    },
    /// A real archived review and a real count of commits since it.
    CommitsSince {
        step: String,
        round: u32,
        archive: String,
        head: String,
        branch: String,
        commits: usize,
    },
}

impl ReviewDelta {
    /// The banner's one honest sentence.
    pub fn banner(&self) -> String {
        match self {
            Self::NoWorkflow { reason } => format!(
                "The pinned flow could not be read ({reason}); the review record cannot be \
                 interpreted."
            ),
            Self::NoReviewStep => "The pinned flow has no per-task review step; there is no \
                                   reviewed commit to show."
                .to_owned(),
            Self::NoArtifact { step } => format!(
                "Review step `{step}` declares no produced artifact, so it has no archived \
                 review to read."
            ),
            Self::NoArchive { step } => format!(
                "No review archive under `attempts/` for `{step}` yet; no reviewed commit is \
                 recorded."
            ),
            Self::Unreadable {
                round,
                archive,
                reason,
                ..
            } => format!(
                "The newest review archive `{archive}` (round {round}) could not be read \
                 ({reason}); the reviewed commit is unknown."
            ),
            Self::MissingHead { round, archive, .. } => format!(
                "The last review archive `{archive}` (round {round}) records no `HEAD:` line, \
                 so the commit it reviewed and the commits since it cannot be shown."
            ),
            Self::MissingCommit {
                round,
                archive,
                head,
                ..
            } => format!(
                "The last review archive `{archive}` (round {round}) records `HEAD: {head}`, \
                 which is not a commit in this repository; the commits since it cannot be \
                 counted."
            ),
            Self::NoBranch {
                round,
                archive,
                head,
                ..
            } => format!(
                "Last reviewed `{head}` in round {round} (`{archive}`); the task records no \
                 branch, so the commits since it cannot be counted."
            ),
            Self::BranchGone {
                round,
                archive,
                head,
                branch,
                ..
            } => format!(
                "Last reviewed `{head}` in round {round} (`{archive}`); the recorded branch \
                 `{branch}` is not present, so the commits since it cannot be counted."
            ),
            Self::NotAncestor {
                round,
                archive,
                head,
                branch,
                ..
            } => format!(
                "Last reviewed `{head}` in round {round} (`{archive}`); that commit is not an \
                 ancestor of `{branch}` (the branch was rewritten or reset), so the commits \
                 since it cannot be counted. The next review covers the whole branch."
            ),
            Self::CannotCount {
                round,
                archive,
                head,
                reason,
                ..
            } => format!(
                "Last reviewed `{head}` in round {round} (`{archive}`); the commits since it \
                 could not be counted ({reason})."
            ),
            Self::CommitsSince {
                round,
                archive,
                head,
                branch,
                commits,
                ..
            } => format!(
                "Last reviewed `{head}` (round {round}, `{archive}`) · {} since on `{branch}`.",
                crate::ui::plural(*commits, "commit")
            ),
        }
    }

    /// A short, human-readable review note for the review bar: present only
    /// when an archived review round actually exists, with no `attempts/`
    /// file path or markdown backtick clutter. No archive -> no banner noise.
    pub fn review_bar_note(&self) -> Option<String> {
        match self {
            Self::CommitsSince {
                round,
                head,
                commits,
                branch,
                ..
            } => {
                let short: String = head.chars().take(8).collect();
                Some(format!(
                    "Last reviewed {short} (round {round}) · {} since on {branch}",
                    crate::ui::plural(*commits, "commit")
                ))
            }
            _ if self.archived_round().is_some() => Some(self.banner()),
            _ => None,
        }
    }

    /// The archived review round this reading came from, when it has one.
    pub fn archived_round(&self) -> Option<u32> {
        match self {
            Self::Unreadable { round, .. }
            | Self::MissingHead { round, .. }
            | Self::MissingCommit { round, .. }
            | Self::NoBranch { round, .. }
            | Self::BranchGone { round, .. }
            | Self::NotAncestor { round, .. }
            | Self::CannotCount { round, .. }
            | Self::CommitsSince { round, .. } => Some(*round),
            Self::NoWorkflow { .. }
            | Self::NoReviewStep
            | Self::NoArtifact { .. }
            | Self::NoArchive { .. } => None,
        }
    }

    /// The reviewed commit the record names, when the archive has one.
    pub fn reviewed_head(&self) -> Option<&str> {
        match self {
            Self::MissingCommit { head, .. }
            | Self::NoBranch { head, .. }
            | Self::BranchGone { head, .. }
            | Self::NotAncestor { head, .. }
            | Self::CannotCount { head, .. }
            | Self::CommitsSince { head, .. } => Some(head),
            _ => None,
        }
    }
}

/// Where one finding in the rail came from.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FindingOrigin {
    /// A numbered `findings/NN.md` the engine recorded (a person's Request
    /// changes note, or a future engine-recorded disposition).
    EngineRecorded { file: String },
    /// A finding read from a review artifact's body, canonical or archived.
    ReviewArtifact {
        artifact: String,
        verdict: Option<String>,
    },
}

impl FindingOrigin {
    /// The rail's short source word.
    pub fn word(&self) -> &'static str {
        match self {
            Self::EngineRecorded { .. } => "Recorded finding",
            Self::ReviewArtifact { .. } => "Review artifact",
        }
    }

    /// The file the finding was read from, relative to the issue folder.
    pub fn file(&self) -> &str {
        match self {
            Self::EngineRecorded { file } => file,
            Self::ReviewArtifact { artifact, .. } => artifact,
        }
    }
}

/// One finding row in the Changes findings rail.
///
/// The row has no invented lifecycle state: `disposition` is present only when
/// the record itself carries a `disposition:` field, and the UI shows it as
/// recorded (read-only). A reviewer's or model's prose never becomes a status.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Finding {
    /// A stable selector suffix, derived from the source file and round.
    pub id: String,
    pub origin: FindingOrigin,
    pub step: Option<String>,
    pub task: Option<u32>,
    pub round: Option<u32>,
    pub budget: Option<u32>,
    pub edge: Option<String>,
    pub source: Option<String>,
    pub at: Option<String>,
    pub file: Option<String>,
    pub line: Option<u32>,
    /// The note or finding text, trimmed.
    pub note: String,
    /// The record's own disposition word, when its front matter carries one.
    pub disposition: Option<String>,
}

impl Finding {
    /// `path:line` when the record or its note names a location.
    pub fn location(&self) -> Option<String> {
        let file = self.file.as_deref().filter(|file| !file.is_empty())?;
        Some(match self.line {
            Some(line) => format!("{file}:{line}"),
            None => file.to_owned(),
        })
    }

    /// `round 1 of 2` when the record names a round/budget, else `round 1`.
    pub fn round_label(&self) -> Option<String> {
        let round = self.round?;
        Some(match self.budget {
            Some(budget) => format!("round {round} of {budget}"),
            None => format!("round {round}"),
        })
    }

    /// The row's accessible summary: every recorded fact, nothing inferred.
    pub fn label(&self) -> String {
        let mut parts = vec![self.origin.word().to_owned(), self.origin.file().to_owned()];
        if let Some(step) = &self.step {
            parts.push(format!("step {step}"));
        }
        if let Some(task) = self.task {
            parts.push(format!("task {task:02}"));
        }
        if let Some(round) = self.round_label() {
            parts.push(round);
        }
        if let Some(location) = self.location() {
            parts.push(location);
        }
        if let Some(disposition) = &self.disposition {
            parts.push(format!("recorded disposition {disposition}"));
        }
        if !self.note.is_empty() {
            parts.push(self.note.clone());
        }
        parts.join(" · ")
    }

    /// The short line under a row's location: the record's own source fields.
    pub fn meta(&self) -> String {
        let mut parts = vec![self.origin.file().to_owned()];
        if let Some(source) = &self.source {
            parts.push(source.clone());
        }
        if let Some(edge) = &self.edge {
            parts.push(format!("edge {edge}"));
        }
        if let Some(at) = &self.at {
            parts.push(at.clone());
        }
        if let FindingOrigin::ReviewArtifact {
            verdict: Some(verdict),
            ..
        } = &self.origin
        {
            parts.push(format!("verdict {verdict}"));
        }
        parts.join(" · ")
    }
}

/// One archived attempt's evidence excerpt.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AttemptRecord {
    pub step: String,
    pub task: u32,
    /// The archive path relative to the issue folder
    /// (`attempts/code-task-01-a1.md`), or `steps/...` for a canonical fallback.
    pub source: String,
    /// True when the record is the canonical `steps/` copy because no archive
    /// existed for this side.
    pub canonical: bool,
    pub round: Option<u32>,
    pub attempt: u32,
    pub outcome: String,
    pub started: String,
    pub finished: String,
    pub duration_ms: u64,
    pub command: Option<String>,
    pub exit_code: Option<i32>,
    pub output: Option<String>,
}

impl AttemptRecord {
    /// The line naming which round/attempt this archive holds.
    pub fn identity(&self) -> String {
        match self.round {
            Some(round) => format!("round {round} · attempt {}", self.attempt),
            None => format!("attempt {}", self.attempt),
        }
    }

    /// The archive's relative path, labelled as a fallback when it is canonical.
    pub fn source_label(&self) -> String {
        if self.canonical {
            format!("{} (current step record; no archive copy)", self.source)
        } else {
            self.source.clone()
        }
    }
}

/// One side of the attempt comparison: a real archive, or why there is none.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AttemptSide {
    Record(AttemptRecord),
    Missing { reason: String },
}

impl AttemptSide {
    /// The real record, when this side has one.
    pub fn record(&self) -> Option<&AttemptRecord> {
        match self {
            Self::Record(record) => Some(record),
            Self::Missing { .. } => None,
        }
    }

    /// The honest fallback sentence when there is no archive copy.
    pub fn missing_reason(&self) -> Option<&str> {
        match self {
            Self::Record(_) => None,
            Self::Missing { reason } => Some(reason),
        }
    }
}

/// Previous and current attempt evidence for one step and task, side by side.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AttemptCompare {
    pub step: String,
    pub task: u32,
    pub previous: AttemptSide,
    pub current: AttemptSide,
}

/// One per-task step offered in the attempt-comparison selector.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AttemptStep {
    pub id: String,
    /// How many `attempts/` archive copies exist for this step and task.
    pub archives: usize,
    /// Whether any archive or canonical step record exists to compare.
    pub has_record: bool,
}

/// Format an attempt duration for a person: milliseconds under a second,
/// seconds rounded to a tenth above (`26.1 s`), dropping a trailing `.0`.
pub fn format_duration_ms(ms: u64) -> String {
    if ms < 1000 {
        return format!("{ms} ms");
    }
    let formatted = format!("{:.1}", ms as f64 / 1000.0);
    let trimmed = formatted.strip_suffix(".0").unwrap_or(&formatted);
    format!("{trimmed} s")
}

/// Read an ISO timestamp's clock part (`19:31:56` out of `2026-12-23T19:31:56Z`).
fn clock_part(iso: &str) -> String {
    match iso.split_once('T') {
        Some((_, time)) if time.len() >= 8 => time[..8].to_owned(),
        _ => iso.to_owned(),
    }
}

/// The compact, readable fact lines for one attempt record: outcome, attempt
/// number, duration, clock range, command and exit code. File paths and raw
/// archive folder names stay out; raw output is shown behind its own toggle.
pub fn attempt_detail_lines(record: &AttemptRecord) -> Vec<String> {
    let mut lines = vec![
        format!("Attempt {} · {}", record.attempt, record.outcome),
        format!("Duration: {}", format_duration_ms(record.duration_ms)),
    ];
    if !record.started.is_empty() && !record.finished.is_empty() {
        lines.push(format!(
            "{} – {}",
            clock_part(&record.started),
            clock_part(&record.finished)
        ));
    } else if !record.started.is_empty() {
        lines.push(format!("Started {}", clock_part(&record.started)));
    }
    if let Some(command) = &record.command {
        lines.push(format!("Command: {command}"));
    }
    if let Some(exit_code) = record.exit_code {
        lines.push(format!("Exit code: {exit_code}"));
    }
    lines
}

/// The one-line summary for the collapsed attempt-history row, naming the
/// selected step and its latest recorded attempt.
pub fn attempt_summary_line(compare: &AttemptCompare) -> String {
    let record = compare
        .current
        .record()
        .or_else(|| compare.previous.record());
    match record {
        Some(record) => format!(
            "{} · attempt {} · {} · {}",
            compare.step,
            record.attempt,
            record.outcome,
            format_duration_ms(record.duration_ms)
        ),
        None => format!("{} · no attempt record", compare.step),
    }
}

/// Pick the step the attempt comparison opens on: the first step with a real
/// record in the pinned flow's order, else the first per-task step.
pub fn default_attempt_step(steps: &[AttemptStep]) -> Option<String> {
    steps
        .iter()
        .find(|step| step.has_record)
        .or_else(|| steps.first())
        .map(|step| step.id.clone())
}

/// One task's real file count and `+/-` diffstat, read from its branch diff.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct TaskStats {
    pub files: usize,
    pub added: usize,
    pub removed: usize,
}

impl TaskStats {
    /// The stats of one task's loaded branch diff.
    pub fn from_diff(diff: &TaskDiff) -> Self {
        Self {
            files: diff.files.len(),
            added: diff.files.iter().map(|file| file.added).sum(),
            removed: diff.files.iter().map(|file| file.removed).sum(),
        }
    }

    /// The card's text: `2 files · +3 −1`.
    pub fn label(self) -> String {
        format!(
            "{} · +{} −{}",
            crate::ui::plural(self.files, "file"),
            self.added,
            self.removed
        )
    }
}

/// One real task's card in the task rail.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TaskCard {
    /// The task's number in the plan.
    pub number: u32,
    pub title: String,
    /// The task's `**What to build:**` paragraph when the file has one.
    pub intent: Option<String>,
    /// The task file's recorded status.
    pub status: Status,
    /// The engine's `**Skipped:**` value when the task is a recorded skip.
    pub skipped: Option<String>,
    /// The foundation progress reading; `None` only when the run cannot read
    /// one, never fabricated as done or planned.
    pub progress: Option<TaskProgress>,
    /// The loaded file count and diffstat; `None` until the task's read lands
    /// (drawn `—`).
    pub stats: Option<TaskStats>,
    pub selected: bool,
}

impl TaskCard {
    /// The card's progress word, or `—` when the run has no reading.
    pub fn progress_label(&self) -> String {
        self.progress
            .map_or_else(|| "—".to_owned(), |progress| progress.label().to_owned())
    }

    /// The card's stats text, or `—` until the task's files are known.
    pub fn stats_label(&self) -> String {
        self.stats.map_or_else(|| "—".to_owned(), TaskStats::label)
    }
}

/// Build the task-rail cards, in task order, from the scanned run and the
/// stats loaded so far. Cards never reorder as reads land, so a late answer
/// only fills in a card's stats.
pub fn task_cards(
    run: &Run,
    selected: Option<u32>,
    stats: &BTreeMap<u32, TaskStats>,
) -> Vec<TaskCard> {
    task_cards_from(
        &run.task_rows,
        |number| run.task_progress(number),
        selected,
        stats,
    )
}

/// The card builder over task rows and a progress reader, kept separate so the
/// model can be tested with real rows and without constructing a whole run.
fn task_cards_from(
    tasks: &[TaskRow],
    progress: impl Fn(u32) -> Option<TaskProgress>,
    selected: Option<u32>,
    stats: &BTreeMap<u32, TaskStats>,
) -> Vec<TaskCard> {
    tasks
        .iter()
        .map(|task| TaskCard {
            number: task.number,
            title: task.title.clone(),
            intent: task.intent.clone(),
            status: task.status,
            skipped: task.skipped.clone(),
            progress: progress(task.number),
            stats: stats.get(&task.number).copied(),
            selected: selected == Some(task.number),
        })
        .collect()
}

/// Resolve the selected task against the tasks that still exist.
///
/// The stored selection wins while it is a real task; otherwise the run's
/// current task wins while it exists; otherwise the first task. An invalid or
/// missing selection resolves to a real task (or `None` when there are none)
/// and never rewrites the stored preference.
pub fn resolve_task_selection(
    tasks: &[u32],
    stored: Option<u32>,
    current: Option<u32>,
) -> Option<u32> {
    stored
        .filter(|task| tasks.contains(task))
        .or_else(|| current.filter(|task| tasks.contains(task)))
        .or_else(|| tasks.first().copied())
}

/// The real count of tasks whose progress is `planned`, when at least one is.
///
/// The count comes from cards built from the run; when no plan gate is open
/// (or no task is planned) there is no `planned` count to show.
pub fn planned_task_count(cards: &[TaskCard]) -> Option<usize> {
    let count = cards
        .iter()
        .filter(|card| card.progress == Some(TaskProgress::Planned))
        .count();
    (count > 0).then_some(count)
}

/// The copy for the Changes empty states.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EmptyState {
    pub title: &'static str,
    pub detail: String,
    /// The real planned task count when a plan gate is open.
    pub planned: Option<usize>,
}

impl EmptyState {
    /// No task file exists yet: there is nothing to review.
    pub fn no_tasks() -> Self {
        Self {
            title: "Nothing to review yet",
            detail: "The plan step writes the tasks; the diff appears once a task runs.".to_owned(),
            planned: None,
        }
    }

    /// The selected task has no files. When a plan gate is open, the detail
    /// carries the real count of planned tasks.
    pub fn no_files(planned: Option<usize>) -> Self {
        let detail = match planned {
            Some(count) => format!(
                "No files for this task. {} planned.",
                crate::ui::plural(count, "task")
            ),
            None => "No files for this task.".to_owned(),
        };
        Self {
            title: "Nothing to review yet",
            detail,
            planned,
        }
    }
}

// ---- the review bar and the shared confirmation ----------------------------

/// The action a review-bar control opens and a confirmation dispatches.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ReviewAction {
    /// Answer the open `approve-result` question with literal `yes` through
    /// `Host::answer` — the same action the Run card offers.
    ApproveResultOpen {
        question: PathBuf,
    },
    /// Answer the open `approve-result` question with literal `no` through
    /// `Host::answer` — the Run card's `Hold the run` side, so the bar and the
    /// card write the same answer through the same seam.
    HoldResultOpen {
        question: PathBuf,
    },
    /// Approve the durable held result through `Host::approve_held_result`.
    ApproveResultHeld,
    RequestChanges {
        task: u32,
    },
    RestartFromCode {
        task: u32,
    },
    RestoreLastGood {
        task: u32,
    },
    /// Skip the task as wontfix with the person's required reason.
    SkipTask {
        task: u32,
    },
    /// Rerun the run from one step with a fresh attempt window.
    RerunFromStep {
        step: String,
    },
}

impl ReviewAction {
    /// The control and confirmation word.
    pub fn label(&self) -> &'static str {
        match self {
            Self::ApproveResultOpen { .. } | Self::ApproveResultHeld => "Approve result",
            Self::HoldResultOpen { .. } => "Hold the run",
            Self::RequestChanges { .. } => "Request changes",
            Self::RestartFromCode { .. } => "Restart from code",
            Self::RestoreLastGood { .. } => "Restore last good",
            Self::SkipTask { .. } => "Skip task…",
            Self::RerunFromStep { .. } => "Rerun from this step…",
        }
    }

    /// The task this action is scoped to; approvals are run-scoped.
    pub fn task(&self) -> Option<u32> {
        match self {
            Self::RequestChanges { task }
            | Self::RestartFromCode { task }
            | Self::RestoreLastGood { task }
            | Self::SkipTask { task } => Some(*task),
            Self::ApproveResultOpen { .. }
            | Self::ApproveResultHeld
            | Self::HoldResultOpen { .. }
            | Self::RerunFromStep { .. } => None,
        }
    }

    /// Whether this is one of the two result approvals.
    pub fn is_approve(&self) -> bool {
        matches!(
            self,
            Self::ApproveResultOpen { .. } | Self::ApproveResultHeld
        )
    }

    /// The literal answer this action writes to an open result question:
    /// `yes` for Approve, `no` for Hold. `None` for actions that are not
    /// answers to the open question.
    pub fn result_answer(&self) -> Option<&'static str> {
        match self {
            Self::ApproveResultOpen { .. } => Some("yes"),
            Self::HoldResultOpen { .. } => Some("no"),
            _ => None,
        }
    }

    /// Whether confirming requires a non-empty note.
    pub fn note_required(&self) -> bool {
        matches!(self, Self::RequestChanges { .. } | Self::SkipTask { .. })
    }
}

/// One actionable control of the review bar with the host's verdict.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct BarAction {
    pub action: ReviewAction,
    /// True only when the host eligibility query allows the action.
    pub enabled: bool,
    /// The engine's short reason when the supported action is refused.
    pub reason: Option<String>,
}

/// Which honest state the review bar is in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ReviewBarState {
    /// The run is done/merged: quiet, no review actions.
    Landed,
    /// The run was abandoned or wontfix: quiet, no review actions.
    Closed,
    /// The open question is the engine's result gate: Approve result answers it.
    OpenResult,
    /// The engine recorded a durable held result: Approve result uses the
    /// held-result host action.
    Held,
    /// An open task can be reviewed through the engine-eligible actions.
    Review,
    /// A non-result question is open, so review actions cannot apply.
    Waiting,
    /// No task/eligible reading is available (for example a failed query).
    Unavailable,
}

impl ReviewBarState {
    /// The word the bar shows for its state.
    pub fn word(self) -> &'static str {
        match self {
            Self::Landed => "Landed",
            Self::Closed => "Closed",
            Self::OpenResult => "Result gate open",
            Self::Held => "Result on hold",
            Self::Review => "Review",
            Self::Waiting => "Waiting on you",
            Self::Unavailable => "Review unavailable",
        }
    }
}

/// The complete, pure reading the Changes review bar draws.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReviewBar {
    pub state: ReviewBarState,
    /// The selected task the actions apply to.
    pub task: Option<u32>,
    /// `task NN · title` for a selected task.
    pub scope: Option<String>,
    /// The one helper line: what the actions apply to and what happens next.
    pub helper: String,
    /// Controls on the bar's main row, in order.
    pub actions: Vec<BarAction>,
    /// Controls behind the overflow trigger.
    pub overflow: Vec<BarAction>,
}

/// One task's recorded branch and worktree, read from the task's branch diff.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TaskBranch {
    pub branch: String,
    pub worktree: Option<PathBuf>,
}

/// One row of the confirmation table.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConfirmRow {
    pub label: &'static str,
    pub value: String,
}

/// The shared confirmation content, built only from the real run record, the
/// pinned graph, the host eligibility verdict and loaded task facts.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ConfirmContent {
    pub title: &'static str,
    pub confirm_label: &'static str,
    pub destructive: bool,
    pub note_required: bool,
    pub rows: Vec<ConfirmRow>,
    pub helper: Option<String>,
}

/// The real facts the confirmation rows are built from.
pub struct ConfirmContext<'a> {
    pub run: &'a Run,
    pub action: &'a ReviewAction,
    pub eligibility: Option<&'a ReviewEligibility>,
    pub held_eligibility: Option<&'a ApproveHeldResultEligibility>,
    pub rerun_eligibility: Option<&'a RerunFromStepEligibility>,
    pub stats: &'a BTreeMap<u32, TaskStats>,
    pub branches: &'a BTreeMap<u32, TaskBranch>,
}

/// The task's scope label: `task NN · title`.
pub fn task_scope(run: &Run, task: u32) -> String {
    match run.task_rows.iter().find(|row| row.number == task) {
        Some(row) => format!("task {task:02} · {}", row.title),
        None => format!("task {task:02}"),
    }
}

/// The open question when it is the engine's result gate, if one is open.
///
/// The Run card answers `Run::question` (the first open question); this
/// returns the same question only when it is the approve-result gate, so
/// Approve result on the bar and on the Run card are one action.
pub fn result_gate_question(run: &Run) -> Option<&Question> {
    let question = run.question.as_ref()?;
    if question.kind != "approve" {
        return None;
    }
    let is_result_gate = match run.graph.as_ref() {
        Some(graph) => graph
            .result_gate()
            .is_some_and(|gate| gate.id == question.asked_by),
        None => question.asked_by == "approve-result",
    };
    is_result_gate.then_some(question)
}

/// The real landing facts the record carries. A record with none returns an
/// empty list; the bar then simply says the run landed and invents no commit.
pub fn landed_facts(run: &Run) -> Vec<String> {
    let mut facts = Vec::new();
    let workflow = run.workflow.trim();
    if !workflow.is_empty() && workflow != "—" {
        facts.push(format!("Flow: {workflow}"));
    }
    if run.tasks_total > 0 {
        facts.push(format!(
            "Recorded tasks: {}/{}",
            run.tasks_done, run.tasks_total
        ));
    }
    if run.attempts > 0 {
        facts.push(format!("Recorded attempts: {}", run.attempts));
    }
    if let Some(age) = run.age() {
        facts.push(if age == "now" {
            "Updated now".to_owned()
        } else {
            format!("Updated {age} ago")
        });
    }
    facts
}

/// Build the review bar from the scanned run, the selected task and the
/// host's eligibility verdicts. Nothing here guesses an action's availability.
pub fn review_bar(
    run: &Run,
    selected: Option<u32>,
    eligibility: Option<&Result<ReviewEligibility, String>>,
    held_eligibility: Option<&Result<ApproveHeldResultEligibility, String>>,
    gate_pending: bool,
    held_pending: bool,
) -> ReviewBar {
    let scope = selected.map(|task| task_scope(run, task));

    if matches!(run.status, RunState::Done | RunState::Merged) {
        let facts = landed_facts(run);
        return ReviewBar {
            state: ReviewBarState::Landed,
            task: selected,
            scope: None,
            helper: if facts.is_empty() {
                "The run landed.".to_owned()
            } else {
                facts.join(" · ")
            },
            actions: Vec::new(),
            overflow: Vec::new(),
        };
    }

    if matches!(run.status, RunState::Abandoned | RunState::Wontfix) {
        return ReviewBar {
            state: ReviewBarState::Closed,
            task: selected,
            scope: None,
            helper: format!(
                "The run is {}; no review actions apply.",
                run.status.as_str()
            ),
            actions: Vec::new(),
            overflow: Vec::new(),
        };
    }

    // Same predicate as the Run tab (`Run::is_held`): a held flag beside an
    // open question belongs to the question, never to `Result on hold`.
    if run.is_held() {
        let mut bar = ReviewBar {
            state: ReviewBarState::Held,
            task: selected,
            scope: None,
            helper: "Approving starts cleanup; nothing has been removed yet.".to_owned(),
            actions: Vec::new(),
            overflow: Vec::new(),
        };
        if held_pending {
            bar.helper = "Approval sent; waiting for the next scan.".to_owned();
        } else {
            match held_availability(eligibility, held_eligibility) {
                Ok(()) => bar.actions.push(BarAction {
                    action: ReviewAction::ApproveResultHeld,
                    enabled: true,
                    reason: None,
                }),
                Err(reason) => bar.actions.push(BarAction {
                    action: ReviewAction::ApproveResultHeld,
                    enabled: false,
                    reason: Some(reason),
                }),
            }
        }
        return bar;
    }

    if let Some(question) = result_gate_question(run) {
        let mut bar = ReviewBar {
            state: ReviewBarState::OpenResult,
            task: selected,
            scope: None,
            helper: open_result_bar_helper(run),
            actions: Vec::new(),
            overflow: Vec::new(),
        };
        if gate_pending {
            bar.helper = "Answer sent; waiting for the next scan to close the question.".to_owned();
        } else {
            // Both sides of the open result gate, with the Run card's words:
            // Approve answers yes and starts cleanup; Hold answers no and
            // keeps the worktrees.
            bar.actions.push(BarAction {
                action: ReviewAction::ApproveResultOpen {
                    question: question.path.clone(),
                },
                enabled: true,
                reason: None,
            });
            bar.actions.push(BarAction {
                action: ReviewAction::HoldResultOpen {
                    question: question.path.clone(),
                },
                enabled: true,
                reason: None,
            });
        }
        if let (Some(task), Some(Ok(review))) = (selected, eligibility) {
            let (request, restart, restore, skip) = task_bar_actions(task, review);
            let mut offered = false;
            // Deliberate difference from `Review`: while the result gate is
            // open, only task actions the engine allows sit beside the gate's
            // two answers (`changes_probe` pins refused ones hidden here),
            // whereas `Review` shows refused supported actions disabled.
            for action in [request, restart, restore, skip] {
                if !action.enabled {
                    continue;
                }
                offered = true;
                if matches!(action.action, ReviewAction::RestoreLastGood { .. }) {
                    bar.overflow.push(action);
                } else {
                    bar.actions.push(action);
                }
            }
            if offered {
                bar.helper = format!(
                    "{} Other actions apply to {}.",
                    bar.helper,
                    task_scope(run, task)
                );
            }
        }
        return bar;
    }

    if let Some(question) = run.question.as_ref() {
        return ReviewBar {
            state: ReviewBarState::Waiting,
            task: selected,
            scope,
            helper: format!(
                "Answer the open {} question before review actions apply.",
                question.asked_by
            ),
            actions: Vec::new(),
            overflow: Vec::new(),
        };
    }

    let Some(task) = selected else {
        return ReviewBar {
            state: ReviewBarState::Unavailable,
            task: None,
            scope: None,
            helper: "There is no task to review yet.".to_owned(),
            actions: Vec::new(),
            overflow: Vec::new(),
        };
    };
    let scope_label = task_scope(run, task);
    let quiet = |state: ReviewBarState, helper: String| ReviewBar {
        state,
        task: Some(task),
        scope: Some(scope_label.clone()),
        helper,
        actions: Vec::new(),
        overflow: Vec::new(),
    };
    match eligibility {
        None => quiet(
            ReviewBarState::Review,
            "Checking which review actions apply…".to_owned(),
        ),
        Some(Err(error)) => quiet(
            ReviewBarState::Unavailable,
            format!("Could not check which review actions apply: {error}"),
        ),
        Some(Ok(review)) => {
            let (request, restart, restore, skip) = task_bar_actions(task, review);
            if !(request.enabled || restart.enabled || restore.enabled || skip.enabled) {
                let reason = request
                    .reason
                    .clone()
                    .or_else(|| restart.reason.clone())
                    .or_else(|| restore.reason.clone())
                    .or_else(|| skip.reason.clone())
                    .unwrap_or_else(|| "No review action applies to this task.".to_owned());
                return quiet(ReviewBarState::Review, reason);
            }
            let mut bar = quiet(
                ReviewBarState::Review,
                format!(
                    "Actions apply to {scope_label}. Request changes sends it back to code with \
                     your note; Restart reruns its code; Restore discards its diff; Skip task \
                     parks it as wontfix for the rest of the run. {POST_MERGE_LIMIT}"
                ),
            );
            bar.actions.push(request);
            bar.actions.push(restart);
            bar.overflow.push(restore);
            bar.overflow.push(skip);
            bar
        }
    }
}

fn task_bar_actions(
    task: u32,
    review: &ReviewEligibility,
) -> (BarAction, BarAction, BarAction, BarAction) {
    let request = match &review.request_changes {
        RequestChangesEligibility::Eligible { .. } => BarAction {
            action: ReviewAction::RequestChanges { task },
            enabled: true,
            reason: None,
        },
        RequestChangesEligibility::Refused { reason } => BarAction {
            action: ReviewAction::RequestChanges { task },
            enabled: false,
            reason: Some(reason.clone()),
        },
    };
    let restart = match &review.restart_from_code {
        RestartFromCodeEligibility::Eligible { .. } => BarAction {
            action: ReviewAction::RestartFromCode { task },
            enabled: true,
            reason: None,
        },
        RestartFromCodeEligibility::Refused { reason } => BarAction {
            action: ReviewAction::RestartFromCode { task },
            enabled: false,
            reason: Some(reason.clone()),
        },
    };
    let restore = match &review.restore_last_good {
        RestoreLastGoodEligibility::Eligible { .. } => BarAction {
            action: ReviewAction::RestoreLastGood { task },
            enabled: true,
            reason: None,
        },
        RestoreLastGoodEligibility::Refused { reason } => BarAction {
            action: ReviewAction::RestoreLastGood { task },
            enabled: false,
            reason: Some(reason.clone()),
        },
    };
    let skip = match &review.skip_task {
        SkipTaskEligibility::Eligible { .. } => BarAction {
            action: ReviewAction::SkipTask { task },
            enabled: true,
            reason: None,
        },
        SkipTaskEligibility::Refused { reason } => BarAction {
            action: ReviewAction::SkipTask { task },
            enabled: false,
            reason: Some(reason.clone()),
        },
    };
    (request, restart, restore, skip)
}

fn held_availability(
    eligibility: Option<&Result<ReviewEligibility, String>>,
    held_eligibility: Option<&Result<ApproveHeldResultEligibility, String>>,
) -> std::result::Result<(), String> {
    if let Some(result) = held_eligibility {
        return match result {
            Ok(ApproveHeldResultEligibility::Eligible { .. }) => Ok(()),
            Ok(ApproveHeldResultEligibility::Refused { reason }) => Err(reason.clone()),
            Err(error) => Err(format!("Could not check the held result: {error}")),
        };
    }
    if let Some(result) = eligibility {
        return match result {
            Ok(review) => match &review.approve_held_result {
                ApproveHeldResultEligibility::Eligible { .. } => Ok(()),
                ApproveHeldResultEligibility::Refused { reason } => Err(reason.clone()),
            },
            Err(error) => Err(format!("Could not check the held result: {error}")),
        };
    }
    Err("Checking whether the held result can be approved…".to_owned())
}

/// Shared outcome clause for a paused result gate, used by both the bar's
/// helper and the modal's `Then` row so neither promises immediate cleanup.
/// `Host::answer` only resumes a host in `Phase::Waiting`; a paused record
/// saves the answer and waits for a person to press Resume.
const PAUSED_GATE_OUTCOME: &str =
    "the gate is satisfied and the run stays paused until you Resume (cleanup then starts)";

fn open_result_bar_helper(run: &Run) -> String {
    if run.status.is_paused() {
        format!(
            "This run is paused. Your choice is saved; Resume continues the run. With Approve \
             result {PAUSED_GATE_OUTCOME}; Hold the run keeps them for review. Merged work is \
             already on main."
        )
    } else {
        "Approve result finishes the run and removes the task worktrees; \
         Hold the run keeps them for review. Merged work is already on main."
            .to_owned()
    }
}

/// Build the shared confirmation table for `action`.
pub fn confirmation(context: ConfirmContext<'_>) -> ConfirmContent {
    match context.action {
        ReviewAction::ApproveResultOpen { .. } => approve_content(&context, true),
        ReviewAction::ApproveResultHeld => approve_content(&context, false),
        ReviewAction::HoldResultOpen { .. } => hold_content(&context),
        ReviewAction::RequestChanges { task } => request_changes_content(&context, *task),
        ReviewAction::RestartFromCode { task } => restart_content(&context, *task),
        ReviewAction::RestoreLastGood { task } => restore_content(&context, *task),
        ReviewAction::SkipTask { task } => skip_task_content(&context, *task),
        ReviewAction::RerunFromStep { step } => rerun_content(&context, step),
    }
}

fn approve_content(context: &ConfirmContext<'_>, open: bool) -> ConfirmContent {
    let run = context.run;
    let gate = approve_gate(
        run,
        context.action,
        context.eligibility,
        context.held_eligibility,
    );
    let rows = vec![
        ConfirmRow {
            label: "Scope",
            value: result_scope(run, context.stats),
        },
        ConfirmRow {
            label: "Will do",
            value: approve_will_do(run, context.branches, gate.as_deref()),
        },
        ConfirmRow {
            label: "Attempt",
            value: approve_attempt_value(run),
        },
        ConfirmRow {
            label: "Reused",
            value: "The record's task files, findings and journal stay; merged work is already \
                    on main."
                .to_owned(),
        },
        ConfirmRow {
            label: "Not touched",
            value: approve_not_touched(open),
        },
        ConfirmRow {
            label: "Then",
            value: approve_then(run, open),
        },
    ];
    ConfirmContent {
        title: "Approve result",
        confirm_label: "Approve result",
        destructive: false,
        note_required: false,
        rows,
        helper: Some(if open {
            "This is the same approve-result question the Run card answers.".to_owned()
        } else {
            "The result is on hold.".to_owned()
        }),
    }
}

/// The confirmation for the open result gate's hold side: the same words as
/// the Run card's `Hold the result` / `Hold the run`, and the literal `no`
/// it writes through the same answer seam as Approve.
fn hold_content(context: &ConfirmContext<'_>) -> ConfirmContent {
    let run = context.run;
    let gate = approve_gate(
        run,
        context.action,
        context.eligibility,
        context.held_eligibility,
    );
    let rows = vec![
        ConfirmRow {
            label: "Scope",
            value: result_scope(run, context.stats),
        },
        ConfirmRow {
            label: "Will do",
            value: match gate {
                Some(gate) => {
                    format!("Answers the open `{gate}` question with no; nothing is cleaned up.")
                }
                None => {
                    "Answers the open result question with no; nothing is cleaned up.".to_owned()
                }
            },
        },
        ConfirmRow {
            label: "Attempt",
            value: approve_attempt_value(run),
        },
        ConfirmRow {
            label: "Reused",
            value: "The task worktrees, branches, merged commits and record stay for review."
                .to_owned(),
        },
        ConfirmRow {
            label: "Not touched",
            value: "Merged work is already on main; nothing merged is touched.".to_owned(),
        },
        ConfirmRow {
            label: "Then",
            value: "The run blocks and keeps the task worktrees for review until a person \
                    looks at it."
                .to_owned(),
        },
    ];
    ConfirmContent {
        title: "Hold the result",
        confirm_label: "Hold the run",
        destructive: false,
        note_required: false,
        rows,
        helper: Some(
            "This is the same approve-result question the Run card answers with Hold.".to_owned(),
        ),
    }
}

fn request_changes_content(context: &ConfirmContext<'_>, task: u32) -> ConfirmContent {
    let run = context.run;
    let (review_step, target, round, budget) =
        match context.eligibility.map(|review| &review.request_changes) {
            Some(RequestChangesEligibility::Eligible {
                review_step,
                target,
                round,
                budget,
            }) => (
                Some(review_step.clone()),
                Some(target.clone()),
                Some(*round),
                Some(*budget),
            ),
            _ => request_changes_fallback(run),
        };
    let steps = downstream_steps(run, target.as_deref());
    let will_run = if steps.is_empty() {
        "—".to_owned()
    } else {
        match &target {
            Some(target) => format!(
                "{} (task {task:02}'s per-task steps from {target} onward)",
                steps.join(", ")
            ),
            None => format!("{} (task {task:02})", steps.join(", ")),
        }
    };
    let discarded = format!("The current review, gates and result approval for task {task:02}.");
    let reused = format!(
        "Plan, other tasks, the pinned flow, journal notes, earlier findings and attempts \
         stay. {}",
        task_branch_kept(context.branches, task)
    );
    let then = match (&review_step, &target, round, budget) {
        (Some(review_step), Some(target), Some(round), Some(budget)) => format!(
            "Sends task {task:02} back along {review_step}'s verdict_changes edge to {target}; \
             round {round} of {budget} is consumed and code reruns with your note as the finding."
        ),
        (Some(review_step), Some(target), _, _) => format!(
            "Sends task {task:02} back along {review_step}'s verdict_changes edge to {target}; \
             code reruns with your note as the finding."
        ),
        _ => format!("Sends task {task:02} back to code with your note as the finding."),
    };
    let rows = vec![
        ConfirmRow {
            label: "Scope",
            value: task_scope(run, task),
        },
        ConfirmRow {
            label: "Will run",
            value: will_run,
        },
        ConfirmRow {
            label: "Reused",
            value: reused,
        },
        ConfirmRow {
            label: "Attempt",
            value: attempt_value(run, target.as_deref(), task, false),
        },
        ConfirmRow {
            label: "Discarded",
            value: discarded,
        },
        ConfirmRow {
            label: "After a merge",
            value: POST_MERGE_LIMIT.to_owned(),
        },
        ConfirmRow {
            label: "Then",
            value: then,
        },
    ];
    ConfirmContent {
        title: "Request changes",
        confirm_label: "Request changes",
        destructive: false,
        note_required: true,
        rows,
        helper: Some(
            "The note is saved as the round's finding; the current review artifact is not \
             rewritten."
                .to_owned(),
        ),
    }
}

fn restart_content(context: &ConfirmContext<'_>, task: u32) -> ConfirmContent {
    let run = context.run;
    let (code_step, reopened) = match context.eligibility.map(|review| &review.restart_from_code) {
        Some(RestartFromCodeEligibility::Eligible {
            code_step,
            reopened,
            ..
        }) => (Some(code_step.clone()), reopened.clone()),
        _ => {
            let code_step = code_step(run);
            let reopened = downstream_steps(run, code_step.as_deref());
            (code_step, reopened)
        }
    };
    let will_run = if reopened.is_empty() {
        "—".to_owned()
    } else {
        format!(
            "{} (task {task:02}, reopened by the restart)",
            reopened.join(", ")
        )
    };
    let discarded = format!("The result gate and current review/gates for task {task:02}.");
    let reused = format!(
        "Plan, other tasks, the pinned flow, journal notes, earlier findings and attempts \
         stay. {}",
        task_branch_kept(context.branches, task)
    );
    let rows = vec![
        ConfirmRow {
            label: "Scope",
            value: task_scope(run, task),
        },
        ConfirmRow {
            label: "Will run",
            value: will_run,
        },
        ConfirmRow {
            label: "Reused",
            value: reused,
        },
        ConfirmRow {
            label: "Attempt",
            value: attempt_value(
                run,
                code_step
                    .as_deref()
                    .or(reopened.first().map(String::as_str)),
                task,
                true,
            ),
        },
        ConfirmRow {
            label: "Discarded",
            value: discarded,
        },
        ConfirmRow {
            label: "After a merge",
            value: POST_MERGE_LIMIT.to_owned(),
        },
        ConfirmRow {
            label: "Then",
            value: "Opens a fresh attempt window for this task's lane and drives code; earlier \
                    attempts and journal notes stay."
                .to_owned(),
        },
    ];
    ConfirmContent {
        title: "Restart from code",
        confirm_label: "Restart from code",
        destructive: false,
        note_required: false,
        rows,
        helper: Some("Other tasks, the plan and the pinned flow stay untouched.".to_owned()),
    }
}

fn restore_content(context: &ConfirmContext<'_>, task: u32) -> ConfirmContent {
    let run = context.run;
    let (branch, code_step, reopened) =
        match context.eligibility.map(|review| &review.restore_last_good) {
            Some(RestoreLastGoodEligibility::Eligible {
                branch,
                code_step,
                reopened,
            }) => (
                Some(branch.clone()),
                Some(code_step.clone()),
                reopened.clone(),
            ),
            _ => {
                let code_step = code_step(run);
                let reopened = downstream_steps(run, code_step.as_deref());
                (None, code_step, reopened)
            }
        };
    let will_run = if reopened.is_empty() {
        "—".to_owned()
    } else {
        format!("{} (task {task:02}, after you resume)", reopened.join(", "))
    };
    let will_revert = match &branch {
        Some(branch) => {
            let worktree = context
                .branches
                .get(&task)
                .and_then(|info| info.worktree.as_ref())
                .map(|path| format!("the worktree at {} is removed", path.display()))
                .unwrap_or_else(|| "the task's worktree is removed".to_owned());
            format!(
                "Branch {branch} is reset to its base and {worktree}; task {task:02}'s files and \
                 diff return to base. Attempts and journal notes are kept."
            )
        }
        None => format!(
            "Task {task:02}'s files and diff return to its base state; attempts and journal \
             notes are kept."
        ),
    };
    let reused = format!(
        "Plan, other tasks, the pinned flow, the issue folder's findings, attempts and journal \
         notes stay; main and every other branch stay. {}",
        match context.branches.get(&task) {
            Some(info) if !info.branch.is_empty() => {
                format!("The task's recorded branch name `{}` stays.", info.branch)
            }
            _ => "The task's recorded `**Branch:**` line, if one exists, stays.".to_owned(),
        }
    );
    let then = match &code_step {
        Some(code_step) => format!(
            "The run pauses at {code_step}; no session starts until you resume, then {} run.",
            if reopened.is_empty() {
                code_step.clone()
            } else {
                reopened.join(", ")
            }
        ),
        None => "The run pauses at code; no session starts until you resume.".to_owned(),
    };
    let rows = vec![
        ConfirmRow {
            label: "Scope",
            value: task_scope(run, task),
        },
        ConfirmRow {
            label: "Will run",
            value: will_run,
        },
        ConfirmRow {
            label: "Reused",
            value: reused,
        },
        ConfirmRow {
            label: "Attempt",
            value: attempt_value(
                run,
                code_step
                    .as_deref()
                    .or(reopened.first().map(String::as_str)),
                task,
                true,
            ),
        },
        ConfirmRow {
            label: "Will revert",
            value: will_revert,
        },
        ConfirmRow {
            label: "After a merge",
            value: POST_MERGE_LIMIT.to_owned(),
        },
        ConfirmRow {
            label: "Then",
            value: then,
        },
    ];
    ConfirmContent {
        title: "Restore last good",
        confirm_label: "Restore last good",
        destructive: true,
        note_required: false,
        rows,
        helper: Some(
            "Main, the issue folder and every other task stay untouched; nothing is pushed."
                .to_owned(),
        ),
    }
}

fn skip_task_content(context: &ConfirmContext<'_>, task: u32) -> ConfirmContent {
    let run = context.run;
    let branch = context
        .branches
        .get(&task)
        .filter(|info| !info.branch.is_empty())
        .map(|info| match &info.worktree {
            Some(worktree) => format!(
                "Branch `{}` and its worktree at {} stay in place for Debris/gc; nothing is pushed.",
                info.branch,
                worktree.display()
            ),
            None => format!(
                "Branch `{}` and its worktree stay in place for Debris/gc; nothing is pushed.",
                info.branch
            ),
        })
        .unwrap_or_else(|| {
            "The task's branch and worktree stay in place for Debris/gc; nothing is pushed."
                .to_owned()
        });
    let rows = vec![
        ConfirmRow {
            label: "Scope",
            value: task_scope(run, task),
        },
        ConfirmRow {
            label: "Will do",
            value: format!(
                "Task {task:02} is skipped as wontfix: the engine writes `**Status:** wontfix` \
                 and `**Skipped:** <reason> · <timestamp>` on its task file, and a **Record:** \
                 note in run.md. No code, gate, review or merge runs for it."
            ),
        },
        ConfirmRow {
            label: "Dependents",
            value: format!("Tasks blocked by task {task:02} stay blocked and do not start."),
        },
        ConfirmRow {
            label: "Not landed",
            value: format!("Task {task:02} is never merged, resolved or counted as landed."),
        },
        ConfirmRow {
            label: "Debris",
            value: branch,
        },
        ConfirmRow {
            label: "Then",
            value: "The run continues with the remaining tasks; a run with only skipped tasks \
                    remaining can finish."
                .to_owned(),
        },
    ];
    ConfirmContent {
        title: "Skip task",
        confirm_label: "Skip task",
        destructive: false,
        note_required: true,
        rows,
        helper: Some(
            "The reason is saved on the task file and in the run record; nothing is skipped \
             until you confirm."
                .to_owned(),
        ),
    }
}

/// The enabled downstream closure of `step` from the scanned graph, for the
/// rerun confirmation when the host verdict is not supplied.
fn rerun_closure(run: &Run, step: &str) -> Vec<String> {
    let Some(graph) = run.graph.as_ref() else {
        return vec![step.to_owned()];
    };
    graph
        .steps
        .iter()
        .filter(|candidate| {
            candidate.enabled
                && (candidate.id == step
                    || graph
                        .resolve(candidate)
                        .iter()
                        .any(|dependency| dependency == step))
        })
        .map(|candidate| candidate.id.clone())
        .collect()
}

fn rerun_content(context: &ConfirmContext<'_>, step: &str) -> ConfirmContent {
    let run = context.run;
    let reopened = match context.rerun_eligibility {
        Some(RerunFromStepEligibility::Eligible { reopened, .. }) => reopened.clone(),
        _ => rerun_closure(run, step),
    };
    let will_run = if reopened.is_empty() {
        format!("`{step}`")
    } else {
        format!(
            "{} (the target and every enabled step downstream of it; all tasks for per-task \
             steps)",
            reopened.join(", ")
        )
    };
    let rows = vec![
        ConfirmRow {
            label: "Scope",
            value: format!("step `{step}`"),
        },
        ConfirmRow {
            label: "Will rerun",
            value: will_run,
        },
        ConfirmRow {
            label: "Kept",
            value: "Earlier rows, attempt and round numbers, archived evidence and findings stay \
                     in the log; the record is not rewritten."
                .to_owned(),
        },
        ConfirmRow {
            label: "Attempt",
            value: "The reopened steps get a fresh attempt window; durable round and archive \
                    numbers continue."
                .to_owned(),
        },
        ConfirmRow {
            label: "After a merge",
            value: "Refused while any task has merged if the reopened set contains a per-task \
                    step or the merge step; a step strictly downstream of the merge (summary, \
                    approve-result, cleanup) is allowed."
                .to_owned(),
        },
        ConfirmRow {
            label: "Then",
            value: format!(
                "Writes step_windows: {step}@<row index> to run.md and drives the run from \
                 `{step}`."
            ),
        },
    ];
    ConfirmContent {
        title: "Rerun from this step",
        confirm_label: "Rerun from this step",
        destructive: true,
        note_required: false,
        rows,
        helper: Some("Nothing is un-completed until you confirm.".to_owned()),
    }
}

fn request_changes_fallback(
    run: &Run,
) -> (Option<String>, Option<String>, Option<u32>, Option<u32>) {
    let found = run.graph.as_ref().and_then(|graph| {
        graph.steps.iter().find_map(|step| {
            step.edges
                .iter()
                .find(|edge| edge.when == Trigger::VerdictChanges)
                .map(|edge| (step.id.clone(), edge.to.clone(), edge.budget()))
        })
    });
    match found {
        Some((step, target, budget)) => (Some(step), Some(target), None, Some(budget)),
        None => (None, None, None, None),
    }
}

fn code_step(run: &Run) -> Option<String> {
    let graph = run.graph.as_ref()?;
    graph
        .steps
        .iter()
        .find(|step| {
            step.enabled
                && step.per_task
                && step.kind == StepKind::Harness
                && (step.id == "code" || step.skill.as_deref() == Some("code"))
        })
        .map(|step| step.id.clone())
}

fn downstream_steps(run: &Run, start: Option<&str>) -> Vec<String> {
    let (Some(graph), Some(start)) = (run.graph.as_ref(), start) else {
        return Vec::new();
    };
    graph.per_task_downstream_of(start)
}

/// What the task's recorded branch and worktree do under a code-resetting
/// action that keeps them (Request changes and Restart from code). Only the
/// loaded facts are named; an unloaded branch/worktree is not guessed.
fn task_branch_kept(branches: &BTreeMap<u32, TaskBranch>, task: u32) -> String {
    match branches.get(&task) {
        Some(info) if !info.branch.is_empty() => match &info.worktree {
            Some(worktree) => format!(
                "Branch `{}` and its worktree at {} stay; nothing is pushed.",
                info.branch,
                worktree.display()
            ),
            None => format!(
                "Branch `{}` and its worktree stay; nothing is pushed.",
                info.branch
            ),
        },
        _ => "No branch or worktree is removed; nothing is pushed.".to_owned(),
    }
}

fn approve_gate(
    run: &Run,
    action: &ReviewAction,
    eligibility: Option<&ReviewEligibility>,
    held_eligibility: Option<&ApproveHeldResultEligibility>,
) -> Option<String> {
    match action {
        ReviewAction::ApproveResultOpen { question }
        | ReviewAction::HoldResultOpen { question } => run
            .open_questions
            .iter()
            .find(|open| &open.path == question)
            .map(|open| open.asked_by.clone())
            .or_else(|| {
                run.graph
                    .as_ref()
                    .and_then(|graph| graph.result_gate())
                    .map(|gate| gate.id.clone())
            }),
        ReviewAction::ApproveResultHeld => {
            if let Some(ApproveHeldResultEligibility::Eligible { gate }) = held_eligibility {
                return Some(gate.clone());
            }
            if let Some(review) = eligibility
                && let ApproveHeldResultEligibility::Eligible { gate } = &review.approve_held_result
            {
                return Some(gate.clone());
            }
            run.graph
                .as_ref()
                .and_then(|graph| graph.result_gate())
                .map(|gate| gate.id.clone())
        }
        _ => None,
    }
}

fn summary_step(run: &Run) -> Option<&Step> {
    let graph = run.graph.as_ref()?;
    graph.steps.iter().find(|step| {
        step.enabled && (step.produces.as_deref() == Some("summary.md") || step.id == "summary")
    })
}

fn summary_publication(run: &Run) -> Option<String> {
    let step = summary_step(run)?;
    let name = step.produces.as_deref().unwrap_or("summary.md");
    let state = run
        .steps
        .iter()
        .find(|view| view.id == step.id)
        .map(|view| view.state);
    Some(match state {
        Some(StepState::Done) => format!("{name} is published"),
        Some(StepState::Running) => format!("{name} is being written"),
        Some(StepState::Waiting) => format!("{name} is waiting"),
        Some(StepState::Failed) => format!("{name} failed"),
        Some(StepState::Skipped) => format!("{name} was skipped"),
        Some(StepState::Held) => format!("{name} is on hold"),
        Some(StepState::Idle) | None => format!("{name} has not run yet"),
    })
}

fn result_scope(run: &Run, stats: &BTreeMap<u32, TaskStats>) -> String {
    let mut parts = Vec::new();
    if run.task_rows.is_empty() {
        parts.push("No tasks recorded".to_owned());
    } else {
        let names: Vec<String> = run
            .task_rows
            .iter()
            .map(|row| task_scope(run, row.number))
            .collect();
        parts.push(format!(
            "{}: {}",
            crate::ui::plural(run.task_rows.len(), "task"),
            names.join(", ")
        ));
        if run
            .task_rows
            .iter()
            .all(|row| stats.contains_key(&row.number))
        {
            let files: usize = run
                .task_rows
                .iter()
                .filter_map(|row| stats.get(&row.number))
                .map(|stats| stats.files)
                .sum();
            parts.push(crate::ui::plural(files, "file"));
        } else {
            parts.push("files not read yet".to_owned());
        }
    }
    if let Some(summary) = summary_publication(run) {
        parts.push(summary);
    }
    parts.join(" · ")
}

fn approve_will_do(run: &Run, branches: &BTreeMap<u32, TaskBranch>, gate: Option<&str>) -> String {
    let mut sentences = Vec::new();
    sentences.push(match gate {
        Some(gate) => format!("Marks the `{gate}` gate satisfied."),
        None => "Marks the result gate satisfied.".to_owned(),
    });
    let cleanup = run.graph.as_ref().and_then(|graph| {
        graph
            .steps
            .iter()
            .find(|step| step.enabled && step.kind == StepKind::Cleanup)
    });
    match cleanup {
        Some(step) => {
            let merged: Vec<String> = run
                .task_rows
                .iter()
                .filter(|row| row.status.is_resolved())
                .map(|row| {
                    let mut label = task_scope(run, row.number);
                    if let Some(info) = branches.get(&row.number)
                        && !info.branch.is_empty()
                    {
                        label.push_str(&format!(" ({})", info.branch));
                    }
                    label
                })
                .collect();
            if merged.is_empty() {
                sentences.push(format!(
                    "`{}` has no merged task worktrees or branches to remove.",
                    step.id
                ));
            } else {
                sentences.push(format!(
                    "`{}` removes the worktrees and branches of merged tasks: {}.",
                    step.id,
                    merged.join(", ")
                ));
            }
        }
        None => sentences.push("The pinned flow has no cleanup step.".to_owned()),
    }
    if let Some(summary) = summary_publication(run) {
        sentences.push(format!("{summary}."));
    }
    sentences.join(" ")
}

fn approve_not_touched(open: bool) -> String {
    if open {
        "Merged work is already on main; nothing merged is touched.".to_owned()
    } else {
        "The earlier hold stays in the record; merged work is already on main and nothing \
         merged is touched."
            .to_owned()
    }
}

fn approve_then(run: &Run, open: bool) -> String {
    if open {
        if run.status.is_paused() {
            format!("Answers the open result question with yes; {PAUSED_GATE_OUTCOME}.")
        } else {
            "Answers the open result question with yes; the gate is satisfied and cleanup starts."
                .to_owned()
        }
    } else {
        "Marks the result gate satisfied and continues at cleanup; nothing has been removed yet."
            .to_owned()
    }
}

fn approve_attempt_value(run: &Run) -> String {
    if !run.has_run {
        return "—".to_owned();
    }
    let recorded = crate::ui::plural(run.attempts, "attempt");
    match run.attempt_budget {
        Some(budget) => format!("No new code attempt · {recorded} recorded · budget {budget}"),
        None => format!("No new code attempt · {recorded} recorded"),
    }
}

/// The real next attempt for `step`/`task` and the configured budget. A reset
/// with `fresh` opens a new window at attempt 1; a Request changes continues
/// the recorded lane's attempts.
fn attempt_value(run: &Run, step: Option<&str>, task: u32, fresh: bool) -> String {
    if !run.has_run {
        return "—".to_owned();
    }
    let Some(step) = step.filter(|step| !step.is_empty()) else {
        return "—".to_owned();
    };
    let next = if fresh {
        1
    } else {
        run.rows
            .iter()
            .filter(|row| row.step == step && row.task.trim().parse::<u32>().ok() == Some(task))
            .filter_map(|row| row.attempt.trim().parse::<u32>().ok())
            .max()
            .map_or(1, |max| max.saturating_add(1))
    };
    match run.attempt_budget {
        Some(budget) => format!("attempt {next} of {budget}"),
        None => format!("attempt {next}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use warp_flow_core::artifact::Status;
    use warp_flow_core::diff::{FileChange, FileStatus};

    fn task(number: u32, title: &str, intent: Option<&str>) -> TaskRow {
        TaskRow {
            number,
            title: title.to_owned(),
            intent: intent.map(str::to_owned),
            status: Status::ReadyForAgent,
            skipped: None,
            blocked_by: Vec::new(),
            branch: None,
            worktree: None,
        }
    }

    #[test]
    fn selection_keeps_a_real_stored_task_then_current_then_first() {
        let tasks = [1, 2, 3];
        assert_eq!(
            resolve_task_selection(&tasks, Some(2), Some(3)),
            Some(2),
            "the stored task wins while it exists"
        );
        assert_eq!(
            resolve_task_selection(&tasks, Some(9), Some(3)),
            Some(3),
            "an invalid stored task falls back to the current task"
        );
        assert_eq!(
            resolve_task_selection(&tasks, Some(9), Some(9)),
            Some(1),
            "when neither is real the first task is used"
        );
        assert_eq!(
            resolve_task_selection(&tasks, None, None),
            Some(1),
            "a missing selection defaults to the first task"
        );
        assert_eq!(
            resolve_task_selection(&[], Some(1), Some(1)),
            None,
            "no tasks resolves to no selection without panicking"
        );
    }

    #[test]
    fn cards_carry_real_intent_progress_selection_and_stats() {
        let tasks = [
            task(1, "First", Some("the first slice.")),
            task(2, "Second", None),
        ];
        let mut stats = BTreeMap::new();
        stats.insert(
            1,
            TaskStats {
                files: 2,
                added: 3,
                removed: 1,
            },
        );
        let cards = task_cards_from(
            &tasks,
            |number| match number {
                1 => Some(TaskProgress::Done),
                2 => Some(TaskProgress::Planned),
                _ => None,
            },
            Some(1),
            &stats,
        );

        assert_eq!(cards.len(), 2);
        assert_eq!(cards[0].number, 1);
        assert_eq!(cards[0].title, "First");
        assert_eq!(cards[0].intent.as_deref(), Some("the first slice."));
        assert_eq!(cards[0].progress, Some(TaskProgress::Done));
        assert_eq!(cards[0].progress_label(), "done");
        assert_eq!(
            cards[0].stats,
            Some(TaskStats {
                files: 2,
                added: 3,
                removed: 1,
            })
        );
        assert_eq!(cards[0].stats_label(), "2 files · +3 −1");
        assert!(cards[0].selected);

        assert_eq!(cards[1].number, 2);
        assert_eq!(cards[1].intent, None, "no intent is not invented");
        assert_eq!(cards[1].progress, Some(TaskProgress::Planned));
        assert_eq!(
            cards[1].stats, None,
            "an unloaded task has no fixed stats and renders —"
        );
        assert_eq!(cards[1].stats_label(), "—");
        assert!(!cards[1].selected);
    }

    #[test]
    fn planned_count_is_real_and_only_present_when_a_plan_gate_is_open() {
        let card = |number: u32, progress: Option<TaskProgress>| TaskCard {
            number,
            title: format!("Task {number}"),
            intent: None,
            status: Status::ReadyForAgent,
            skipped: None,
            progress,
            stats: None,
            selected: false,
        };
        let planned = vec![
            card(1, Some(TaskProgress::Planned)),
            card(2, Some(TaskProgress::Planned)),
        ];
        assert_eq!(planned_task_count(&planned), Some(2));

        let mixed = vec![
            card(1, Some(TaskProgress::Planned)),
            card(2, Some(TaskProgress::Running)),
        ];
        assert_eq!(planned_task_count(&mixed), Some(1));

        let started = vec![card(1, Some(TaskProgress::Running))];
        assert_eq!(planned_task_count(&started), None);
        assert_eq!(planned_task_count(&[]), None);
    }

    #[test]
    fn empty_states_say_nothing_to_review_and_name_a_real_planned_count() {
        let no_tasks = EmptyState::no_tasks();
        assert_eq!(no_tasks.title, "Nothing to review yet");
        assert_eq!(no_tasks.planned, None);
        assert!(no_tasks.detail.contains("plan step writes the tasks"));

        let no_files = EmptyState::no_files(None);
        assert_eq!(no_files.title, "Nothing to review yet");
        assert_eq!(no_files.detail, "No files for this task.");
        assert_eq!(no_files.planned, None);

        let planned = EmptyState::no_files(Some(2));
        assert_eq!(planned.title, "Nothing to review yet");
        assert_eq!(planned.detail, "No files for this task. 2 tasks planned.");
        assert_eq!(planned.planned, Some(2));

        let one = EmptyState::no_files(Some(1));
        assert_eq!(one.detail, "No files for this task. 1 task planned.");
    }

    #[test]
    fn stats_come_from_the_real_diff_files() {
        let diff = TaskDiff {
            task: 1,
            branch: "agent/01-demo".to_owned(),
            exists: true,
            diff_available: true,
            worktree: None,
            base: "main".to_owned(),
            commits: 2,
            files: vec![
                FileChange {
                    path: "src/a.rs".to_owned(),
                    old_path: None,
                    added: 4,
                    removed: 1,
                    binary: false,
                    status: FileStatus::Modified,
                },
                FileChange {
                    path: "src/b.rs".to_owned(),
                    old_path: None,
                    added: 2,
                    removed: 0,
                    binary: false,
                    status: FileStatus::Added,
                },
            ],
            patch: String::new(),
            artifacts: Vec::new(),
            note: None,
        };
        let stats = TaskStats::from_diff(&diff);
        assert_eq!(
            stats,
            TaskStats {
                files: 2,
                added: 6,
                removed: 1,
            }
        );
        assert_eq!(stats.label(), "2 files · +6 −1");
    }

    use warp_flow_core::graph::Workflow;

    fn run(state: RunState) -> Run {
        Run {
            key: crate::store::RunKey {
                repo: PathBuf::from("/tmp/repo"),
                id: "demo".to_owned(),
            },
            dir: PathBuf::from("/tmp/repo/.scratch/demo"),
            has_run: true,
            title: "Demo".to_owned(),
            column: state.column(false),
            status: state,
            held_result: false,
            waiting_for_door: false,
            step: "review".to_owned(),
            workflow: "implement@1".to_owned(),
            attempts: 1,
            attempt_budget: Some(5),
            tasks_total: 0,
            tasks_done: 0,
            task_rows: Vec::new(),
            task_levels: Vec::new(),
            question: None,
            open_questions: Vec::new(),
            rows: Vec::new(),
            stop_reason: None,
            graph: None,
            workflow_path: None,
            workflow_note: None,
            steps: Vec::new(),
            spec: String::new(),
            result_summary: None,
            tasks: String::new(),
            sessions: Vec::new(),
            repairs: Vec::new(),
            evidence: Vec::new(),
            note: None,
            started: None,
            archived: false,
            updated: None,
            scan_stamp: 0,
        }
    }

    fn task_row(number: u32, title: &str, status: Status) -> TaskRow {
        TaskRow {
            number,
            title: title.to_owned(),
            intent: None,
            status,
            skipped: None,
            blocked_by: Vec::new(),
            branch: None,
            worktree: None,
        }
    }

    fn approve_question(asked_by: &str) -> Question {
        Question {
            path: PathBuf::from("/tmp/repo/.scratch/demo/questions/01.md"),
            kind: "approve".to_owned(),
            title: "Approve the result?".to_owned(),
            body: String::new(),
            asked_by: asked_by.to_owned(),
            task: None,
            options: vec!["yes".to_owned(), "no".to_owned()],
        }
    }

    fn review_graph() -> Workflow {
        Workflow::parse(
            r#"schema = 3
name = "implement"
revision = 1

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
"#,
        )
        .expect("the review graph parses")
    }

    fn result_graph() -> Workflow {
        Workflow::parse(
            r#"schema = 3
name = "implement"
revision = 1

[[step]]
id = "summary"
kind = "harness"
skill = "summary"
produces = "summary.md"

[[step]]
id = "approve-result"
kind = "question"
depends_on = ["summary"]

[[step]]
id = "cleanup"
kind = "cleanup"
depends_on = ["approve-result"]
"#,
        )
        .expect("the result graph parses")
    }

    fn refused_eligibility(task: u32) -> ReviewEligibility {
        ReviewEligibility {
            task,
            request_changes: RequestChangesEligibility::Refused {
                reason: "request is refused".to_owned(),
            },
            restart_from_code: RestartFromCodeEligibility::Refused {
                reason: "restart is refused".to_owned(),
            },
            restore_last_good: RestoreLastGoodEligibility::Refused {
                reason: "restore is refused".to_owned(),
            },
            approve_held_result: ApproveHeldResultEligibility::Refused {
                reason: "no held result".to_owned(),
            },
            skip_task: SkipTaskEligibility::Refused {
                reason: "skip is refused".to_owned(),
            },
        }
    }

    #[test]
    fn landed_bar_is_quiet_with_only_real_facts() {
        let mut landed = run(RunState::Done);
        landed.tasks_total = 2;
        landed.tasks_done = 1;
        landed.attempts = 3;
        let bar = review_bar(&landed, Some(1), None, None, false, false);
        assert_eq!(bar.state, ReviewBarState::Landed);
        assert_eq!(bar.state.word(), "Landed");
        assert!(bar.actions.is_empty() && bar.overflow.is_empty());
        assert!(bar.helper.contains("Flow: implement@1"));
        assert!(bar.helper.contains("Recorded tasks: 1/2"));
        assert!(bar.helper.contains("Recorded attempts: 3"));

        let mut bare = run(RunState::Done);
        bare.workflow = "—".to_owned();
        bare.attempts = 0;
        let bar = review_bar(&bare, None, None, None, false, false);
        assert_eq!(bar.helper, "The run landed.");
        assert!(
            !bar.helper.contains("Recorded"),
            "no landing fact is invented: {}",
            bar.helper
        );

        let mut closed = run(RunState::Abandoned);
        closed.held_result = true;
        let bar = review_bar(&closed, None, None, None, false, false);
        assert_eq!(bar.state, ReviewBarState::Closed);
        assert!(bar.actions.is_empty() && bar.overflow.is_empty());
    }

    #[test]
    fn open_result_and_held_bars_offer_only_the_shared_approval() {
        let mut open = run(RunState::Waiting);
        open.task_rows = vec![task_row(1, "First task", Status::ReadyForAgent)];
        open.graph = Some(result_graph());
        let question = approve_question("approve-result");
        open.question = Some(question.clone());
        open.open_questions = vec![question];
        let refused = refused_eligibility(1);
        let bar = review_bar(
            &open,
            Some(1),
            Some(&Ok(refused.clone())),
            None,
            false,
            false,
        );
        assert_eq!(bar.state, ReviewBarState::OpenResult);
        assert_eq!(bar.actions.len(), 2, "both sides of the gate are offered");
        assert_eq!(
            bar.actions[0].action,
            ReviewAction::ApproveResultOpen {
                question: PathBuf::from("/tmp/repo/.scratch/demo/questions/01.md")
            }
        );
        assert_eq!(
            bar.actions[1].action,
            ReviewAction::HoldResultOpen {
                question: PathBuf::from("/tmp/repo/.scratch/demo/questions/01.md")
            },
            "Hold answers the same question with the literal no"
        );
        assert_eq!(bar.actions[0].action.result_answer(), Some("yes"));
        assert_eq!(bar.actions[1].action.result_answer(), Some("no"));
        assert!(bar.actions.iter().all(|action| action.enabled));
        assert!(bar.helper.contains("removes the task worktrees"));
        assert!(bar.helper.contains("Hold the run keeps them for review"));
        assert!(bar.helper.contains("Merged work is already on main"));
        let pending = review_bar(
            &open,
            Some(1),
            Some(&Ok(refused.clone())),
            None,
            true,
            false,
        );
        assert!(
            pending.actions.is_empty(),
            "an answered gate is not offered again (neither side)"
        );
        assert!(pending.helper.contains("waiting for the next scan"));

        let mut held = run(RunState::Blocked);
        held.held_result = true;
        held.graph = Some(result_graph());
        held.task_rows = vec![task_row(1, "Demo", Status::Resolved)];
        let eligible = ApproveHeldResultEligibility::Eligible {
            gate: "approve-result".to_owned(),
        };
        let bar = review_bar(
            &held,
            Some(1),
            Some(&Ok(refused.clone())),
            Some(&Ok(eligible)),
            false,
            false,
        );
        assert_eq!(bar.state, ReviewBarState::Held);
        assert_eq!(bar.actions.len(), 1);
        assert_eq!(bar.actions[0].action, ReviewAction::ApproveResultHeld);
        assert!(bar.actions[0].enabled);
        assert!(bar.helper.contains("nothing has been removed yet"));
        let pending = review_bar(&held, Some(1), None, None, false, true);
        assert!(pending.actions.is_empty());
        assert!(pending.helper.contains("Approval sent"));
        let refused_held = ApproveHeldResultEligibility::Refused {
            reason: "cleanup has started".to_owned(),
        };
        let bar = review_bar(&held, Some(1), None, Some(&Ok(refused_held)), false, false);
        assert!(!bar.actions[0].enabled);
        assert_eq!(
            bar.actions[0].reason.as_deref(),
            Some("cleanup has started")
        );
    }

    #[test]
    fn held_flag_with_open_question_is_not_the_held_bar() {
        let mut held = run(RunState::Blocked);
        held.held_result = true;
        held.graph = Some(result_graph());
        let question = Question {
            kind: "text".to_owned(),
            title: "Which?".to_owned(),
            asked_by: "review".to_owned(),
            ..approve_question("review")
        };
        held.question = Some(question.clone());
        held.open_questions = vec![question];
        let bar = review_bar(&held, Some(1), None, None, false, false);
        assert_eq!(bar.state, ReviewBarState::Waiting);
        assert_eq!(bar.state.word(), "Waiting on you");
        assert!(
            bar.actions
                .iter()
                .all(|action| action.action != ReviewAction::ApproveResultHeld),
            "an open question never offers Approve held result"
        );

        // An open result gate with a stale held flag belongs to the gate,
        // with the open gate's two answers rather than the held approval.
        let gate = approve_question("approve-result");
        held.question = Some(gate.clone());
        held.open_questions = vec![gate];
        let bar = review_bar(&held, Some(1), None, None, false, false);
        assert_eq!(bar.state, ReviewBarState::OpenResult);
        assert!(
            bar.actions
                .iter()
                .all(|action| action.action != ReviewAction::ApproveResultHeld)
        );
    }

    #[test]
    fn open_result_copy_promises_cleanup_immediately_only_when_not_paused() {
        let stats = BTreeMap::new();
        let branches = BTreeMap::new();
        let action = ReviewAction::ApproveResultOpen {
            question: PathBuf::from("/tmp/repo/.scratch/demo/questions/01.md"),
        };

        let mut active = run(RunState::Waiting);
        active.graph = Some(result_graph());
        let question = approve_question("approve-result");
        active.question = Some(question.clone());
        active.open_questions = vec![question];
        let bar = review_bar(&active, Some(1), None, None, false, false);
        assert!(
            bar.helper
                .contains("Approve result finishes the run and removes the task worktrees")
        );
        let content = confirmation(ConfirmContext {
            run: &active,
            action: &action,
            eligibility: None,
            held_eligibility: None,
            rerun_eligibility: None,
            stats: &stats,
            branches: &branches,
        });
        assert!(content.rows.iter().any(|row| {
            row.label == "Then"
                && row
                    .value
                    .contains("the gate is satisfied and cleanup starts.")
        }));
        let helper = content.helper.unwrap_or_default();
        assert!(!helper.contains("nothing is sent until you confirm"));

        let mut paused = active.clone();
        paused.status = RunState::Paused;
        let bar = review_bar(&paused, Some(1), None, None, false, false);
        assert!(
            bar.helper
                .contains("This run is paused. Your choice is saved")
        );
        assert!(bar.helper.contains(PAUSED_GATE_OUTCOME));
        assert!(!bar.helper.contains("Approve result finishes the run"));
        let content = confirmation(ConfirmContext {
            run: &paused,
            action: &action,
            eligibility: None,
            held_eligibility: None,
            rerun_eligibility: None,
            stats: &stats,
            branches: &branches,
        });
        assert!(
            content
                .rows
                .iter()
                .any(|row| row.label == "Then" && row.value.contains(PAUSED_GATE_OUTCOME))
        );
        assert!(
            !content
                .helper
                .unwrap_or_default()
                .contains("nothing is sent until you confirm")
        );
    }

    #[test]
    fn review_bar_uses_the_host_verdicts_and_hides_all_refused_actions() {
        let mut review = run(RunState::Blocked);
        review.task_rows = vec![task_row(1, "First task", Status::ReadyForAgent)];
        review.graph = Some(review_graph());
        let eligibility = ReviewEligibility {
            task: 1,
            request_changes: RequestChangesEligibility::Eligible {
                review_step: "review".to_owned(),
                target: "code".to_owned(),
                round: 1,
                budget: 2,
            },
            restart_from_code: RestartFromCodeEligibility::Refused {
                reason: "no code work started".to_owned(),
            },
            restore_last_good: RestoreLastGoodEligibility::Refused {
                reason: "no recorded branch".to_owned(),
            },
            approve_held_result: ApproveHeldResultEligibility::Refused {
                reason: "no held result".to_owned(),
            },
            skip_task: SkipTaskEligibility::Eligible { task: 1 },
        };
        let bar = review_bar(&review, Some(1), Some(&Ok(eligibility)), None, false, false);
        assert_eq!(bar.state, ReviewBarState::Review);
        assert_eq!(bar.scope.as_deref(), Some("task 01 · First task"));
        assert!(bar.helper.contains("Actions apply to task 01 · First task"));
        assert!(
            bar.helper.contains("refused for the rest of this run"),
            "the bar states the post-merge limit before any click: {}",
            bar.helper
        );
        assert_eq!(bar.actions.len(), 2);
        assert!(bar.actions[0].enabled);
        assert_eq!(
            bar.actions[0].action,
            ReviewAction::RequestChanges { task: 1 }
        );
        assert!(!bar.actions[1].enabled);
        assert_eq!(
            bar.actions[1].reason.as_deref(),
            Some("no code work started")
        );
        assert_eq!(bar.overflow.len(), 2);
        assert!(!bar.overflow[0].enabled);
        assert_eq!(
            bar.overflow[0].reason.as_deref(),
            Some("no recorded branch")
        );
        assert_eq!(bar.overflow[1].action, ReviewAction::SkipTask { task: 1 });
        assert!(bar.overflow[1].enabled);

        let all_refused = review_bar(
            &review,
            Some(1),
            Some(&Ok(refused_eligibility(1))),
            None,
            false,
            false,
        );
        assert!(all_refused.actions.is_empty() && all_refused.overflow.is_empty());
        assert_eq!(all_refused.helper, "request is refused");

        let waiting = {
            let mut run = run(RunState::Waiting);
            run.task_rows = vec![task_row(1, "First task", Status::ReadyForAgent)];
            run.question = Some(Question {
                path: PathBuf::from("/tmp/repo/.scratch/demo/questions/01.md"),
                kind: "text".to_owned(),
                title: "Which?".to_owned(),
                body: String::new(),
                asked_by: "review".to_owned(),
                task: None,
                options: Vec::new(),
            });
            let bar = review_bar(&run, Some(1), None, None, false, false);
            assert_eq!(bar.state, ReviewBarState::Waiting);
            assert!(bar.actions.is_empty());
            assert!(bar.helper.contains("Answer the open review question"));
            run
        };
        let _ = waiting;
    }

    #[test]
    fn confirmation_rows_carry_real_attempts_and_the_pinned_graph_chain() {
        let mut run = run(RunState::Blocked);
        run.task_rows = vec![task_row(1, "First task", Status::ReadyForAgent)];
        run.graph = Some(review_graph());
        run.rows = vec![
            crate::store::RunRow {
                step: "code".to_owned(),
                task: "01".to_owned(),
                attempt: "1".to_owned(),
                outcome: "done".to_owned(),
                at: String::new(),
            },
            crate::store::RunRow {
                step: "lint".to_owned(),
                task: "01".to_owned(),
                attempt: "1".to_owned(),
                outcome: "done".to_owned(),
                at: String::new(),
            },
            crate::store::RunRow {
                step: "review".to_owned(),
                task: "01".to_owned(),
                attempt: "1".to_owned(),
                outcome: "done".to_owned(),
                at: String::new(),
            },
        ];
        let eligibility = ReviewEligibility {
            task: 1,
            request_changes: RequestChangesEligibility::Eligible {
                review_step: "review".to_owned(),
                target: "code".to_owned(),
                round: 1,
                budget: 2,
            },
            restart_from_code: RestartFromCodeEligibility::Eligible {
                code_step: "code".to_owned(),
                reopened: vec!["code".to_owned(), "lint".to_owned(), "review".to_owned()],
            },
            restore_last_good: RestoreLastGoodEligibility::Eligible {
                branch: "agent/01-first".to_owned(),
                code_step: "code".to_owned(),
                reopened: vec!["code".to_owned(), "lint".to_owned(), "review".to_owned()],
            },
            approve_held_result: ApproveHeldResultEligibility::Refused {
                reason: "no held result".to_owned(),
            },
            skip_task: SkipTaskEligibility::Eligible { task: 1 },
        };
        let stats = BTreeMap::new();
        let branches = BTreeMap::new();
        let row_value = |content: &ConfirmContent, label: &str| {
            content
                .rows
                .iter()
                .find(|row| row.label == label)
                .map(|row| row.value.clone())
                .unwrap_or_else(|| panic!("missing {label} row"))
        };

        let request = confirmation(ConfirmContext {
            run: &run,
            action: &ReviewAction::RequestChanges { task: 1 },
            eligibility: Some(&eligibility),
            held_eligibility: None,
            rerun_eligibility: None,
            stats: &stats,
            branches: &branches,
        });
        assert!(request.note_required);
        assert!(!request.destructive);
        assert_eq!(row_value(&request, "Scope"), "task 01 · First task");
        assert!(row_value(&request, "Will run").contains("code, lint, review"));
        assert_eq!(row_value(&request, "Attempt"), "attempt 2 of 5");
        assert!(
            row_value(&request, "Discarded").contains("current review, gates and result approval")
        );
        assert!(row_value(&request, "Reused").contains("Plan, other tasks, the pinned flow"));
        assert!(row_value(&request, "Reused").contains("nothing is pushed"));
        let post_merge = row_value(&request, "After a merge");
        assert!(
            post_merge.contains("Request changes, Restart from code and Restore last good")
                && post_merge.contains("a new run is needed")
        );
        assert!(row_value(&request, "Then").contains("round 1 of 2"));

        let restart = confirmation(ConfirmContext {
            run: &run,
            action: &ReviewAction::RestartFromCode { task: 1 },
            eligibility: Some(&eligibility),
            held_eligibility: None,
            rerun_eligibility: None,
            stats: &stats,
            branches: &branches,
        });
        assert!(!restart.destructive);
        assert_eq!(row_value(&restart, "Attempt"), "attempt 1 of 5");
        assert!(row_value(&restart, "Will run").contains("code, lint, review"));
        assert!(row_value(&restart, "Discarded").contains("result gate and current review/gates"));
        assert!(row_value(&restart, "Reused").contains("earlier findings and attempts stay"));
        assert!(row_value(&restart, "After a merge").contains("refused for the rest of this run"));

        let restore = confirmation(ConfirmContext {
            run: &run,
            action: &ReviewAction::RestoreLastGood { task: 1 },
            eligibility: Some(&eligibility),
            held_eligibility: None,
            rerun_eligibility: None,
            stats: &stats,
            branches: &branches,
        });
        assert!(
            restore.destructive,
            "Restore is the destructive confirmation"
        );
        assert_eq!(row_value(&restore, "Attempt"), "attempt 1 of 5");
        assert!(row_value(&restore, "Will revert").contains("agent/01-first"));
        assert!(row_value(&restore, "Will revert").contains("journal notes are kept"));
        assert!(row_value(&restore, "Then").contains("pauses at code"));
        assert!(row_value(&restore, "Reused").contains("main and every other branch stay"));
        assert!(row_value(&restore, "After a merge").contains("a new run is needed"));

        // No record: the Attempt row is `—`, never a fixed budget.
        run.has_run = false;
        let unknown = confirmation(ConfirmContext {
            run: &run,
            action: &ReviewAction::RequestChanges { task: 1 },
            eligibility: Some(&eligibility),
            held_eligibility: None,
            rerun_eligibility: None,
            stats: &stats,
            branches: &branches,
        });
        assert_eq!(row_value(&unknown, "Attempt"), "—");
    }

    #[test]
    fn approve_confirmation_shows_real_cleanup_and_summary_scope() {
        let mut run = run(RunState::Waiting);
        run.workflow = "implement@1".to_owned();
        run.attempt_budget = Some(4);
        run.attempts = 2;
        run.graph = Some(result_graph());
        run.task_rows = vec![
            task_row(1, "Demo", Status::Resolved),
            task_row(2, "Later", Status::ReadyForAgent),
        ];
        run.steps = vec![
            crate::store::StepView {
                id: "summary".to_owned(),
                kind: None,
                detail: String::new(),
                per_task: false,
                state: StepState::Done,
                note: None,
                lanes: Vec::new(),
            },
            crate::store::StepView {
                id: "approve-result".to_owned(),
                kind: None,
                detail: String::new(),
                per_task: false,
                state: StepState::Waiting,
                note: None,
                lanes: Vec::new(),
            },
            crate::store::StepView {
                id: "cleanup".to_owned(),
                kind: None,
                detail: String::new(),
                per_task: false,
                state: StepState::Idle,
                note: None,
                lanes: Vec::new(),
            },
        ];
        let question = approve_question("approve-result");
        run.question = Some(question.clone());
        run.open_questions = vec![question];
        let mut stats = BTreeMap::new();
        stats.insert(
            1,
            TaskStats {
                files: 2,
                added: 3,
                removed: 1,
            },
        );
        stats.insert(
            2,
            TaskStats {
                files: 1,
                added: 1,
                removed: 0,
            },
        );
        let mut branches = BTreeMap::new();
        branches.insert(
            1,
            TaskBranch {
                branch: "agent/01-demo".to_owned(),
                worktree: Some(PathBuf::from("/tmp/worktrees/01")),
            },
        );
        let content = confirmation(ConfirmContext {
            run: &run,
            action: &ReviewAction::ApproveResultOpen {
                question: PathBuf::from("/tmp/repo/.scratch/demo/questions/01.md"),
            },
            eligibility: None,
            held_eligibility: None,
            rerun_eligibility: None,
            stats: &stats,
            branches: &branches,
        });
        let row = |label: &str| {
            content
                .rows
                .iter()
                .find(|row| row.label == label)
                .map(|row| row.value.clone())
                .unwrap_or_else(|| panic!("missing {label} row"))
        };
        assert!(!content.destructive);
        assert!(!content.note_required);
        assert!(row("Scope").contains("2 tasks: task 01 · Demo, task 02 · Later"));
        assert!(row("Scope").contains("3 files"));
        assert!(row("Scope").contains("summary.md is published"));
        assert!(row("Will do").contains("`approve-result` gate satisfied"));
        assert!(row("Will do").contains("cleanup"));
        assert!(row("Will do").contains("agent/01-demo"));
        assert!(row("Will do").contains("task 01 · Demo (agent/01-demo)"));
        assert!(!row("Will do").contains("task 02 · Later ("));
        assert!(row("Attempt").contains("budget 4"));
        assert!(!row("Attempt").contains("of 3"));
        assert!(row("Not touched").contains("nothing merged is touched"));
        assert!(row("Then").contains("Answers the open result question with yes"));

        // The hold side of the same gate: the Run card's words and the literal no.
        let held_gate = confirmation(ConfirmContext {
            run: &run,
            action: &ReviewAction::HoldResultOpen {
                question: PathBuf::from("/tmp/repo/.scratch/demo/questions/01.md"),
            },
            eligibility: None,
            held_eligibility: None,
            rerun_eligibility: None,
            stats: &stats,
            branches: &branches,
        });
        assert_eq!(held_gate.title, "Hold the result");
        assert_eq!(held_gate.confirm_label, "Hold the run");
        let held_row = |label: &str| {
            held_gate
                .rows
                .iter()
                .find(|row| row.label == label)
                .map(|row| row.value.clone())
                .unwrap_or_else(|| panic!("missing {label} row"))
        };
        assert!(held_row("Will do").contains("with no"));
        assert!(held_row("Will do").contains("nothing is cleaned up"));
        assert!(held_row("Not touched").contains("nothing merged is touched"));
        assert!(held_row("Then").contains("keeps the task worktrees"));
        assert!(
            held_gate
                .helper
                .as_deref()
                .is_some_and(|helper| helper.contains("Hold"))
        );
        assert!(!held_gate.destructive);

        let held = confirmation(ConfirmContext {
            run: &run,
            action: &ReviewAction::ApproveResultHeld,
            eligibility: None,
            held_eligibility: Some(&ApproveHeldResultEligibility::Eligible {
                gate: "approve-result".to_owned(),
            }),
            rerun_eligibility: None,
            stats: &stats,
            branches: &branches,
        });
        let row = |label: &str| {
            held.rows
                .iter()
                .find(|row| row.label == label)
                .map(|row| row.value.clone())
                .unwrap_or_else(|| panic!("missing {label} row"))
        };
        assert!(row("Not touched").contains("earlier hold stays in the record"));
        assert!(row("Not touched").contains("nothing merged is touched"));
        assert!(row("Then").contains("continues at cleanup"));
    }

    #[test]
    fn review_delta_banners_name_real_facts_and_refuse_to_invent_a_count() {
        let counted = ReviewDelta::CommitsSince {
            step: "review".to_owned(),
            round: 2,
            archive: "attempts/review-01-a2.md".to_owned(),
            head: "1111111111111111111111111111111111111111".to_owned(),
            branch: "agent/01-first".to_owned(),
            commits: 3,
        };
        let banner = counted.banner();
        assert!(
            banner.contains("1111111111111111111111111111111111111111"),
            "{banner}"
        );
        assert!(banner.contains("round 2"), "{banner}");
        assert!(banner.contains("attempts/review-01-a2.md"), "{banner}");
        assert!(banner.contains("3 commits since"), "{banner}");
        assert!(banner.contains("agent/01-first"), "{banner}");
        assert_eq!(
            counted.reviewed_head(),
            Some("1111111111111111111111111111111111111111")
        );
        assert_eq!(counted.archived_round(), Some(2));

        let one = ReviewDelta::CommitsSince {
            step: "review".to_owned(),
            round: 2,
            archive: "attempts/review-01-a2.md".to_owned(),
            head: "1111111111111111111111111111111111111111".to_owned(),
            branch: "agent/01-first".to_owned(),
            commits: 1,
        };
        assert!(one.banner().contains("1 commit since"), "{}", one.banner());
        let zero = ReviewDelta::CommitsSince {
            step: "review".to_owned(),
            round: 2,
            archive: "attempts/review-01-a2.md".to_owned(),
            head: "1111111111111111111111111111111111111111".to_owned(),
            branch: "agent/01-first".to_owned(),
            commits: 0,
        };
        assert!(
            zero.banner().contains("0 commits since"),
            "{}",
            zero.banner()
        );

        let missing_head = ReviewDelta::MissingHead {
            step: "review".to_owned(),
            round: 1,
            archive: "attempts/review-01-a1.md".to_owned(),
        };
        assert!(missing_head.banner().contains("no `HEAD:` line"));
        assert_eq!(missing_head.reviewed_head(), None);

        let not_ancestor = ReviewDelta::NotAncestor {
            step: "review".to_owned(),
            round: 1,
            archive: "attempts/review-01-a1.md".to_owned(),
            head: "2222222".to_owned(),
            branch: "agent/01-first".to_owned(),
        };
        assert!(not_ancestor.banner().contains("not an ancestor"));
        assert!(
            not_ancestor.banner().contains("rewritten or reset"),
            "the fallback says why the count is unavailable"
        );
        // No branch is a sentence, not a zero.
        let missing_commit = ReviewDelta::MissingCommit {
            step: "review".to_owned(),
            round: 1,
            archive: "attempts/review-01-a1.md".to_owned(),
            head: "deadbeef".to_owned(),
        };
        assert!(
            missing_commit
                .banner()
                .contains("not a commit in this repository")
        );
        assert_eq!(ReviewDelta::NoReviewStep.archived_round(), None);
    }

    #[test]
    fn finding_rows_display_only_recorded_location_round_and_disposition() {
        let finding = Finding {
            id: "finding-01".to_owned(),
            origin: FindingOrigin::EngineRecorded {
                file: "findings/01.md".to_owned(),
            },
            step: Some("review".to_owned()),
            task: Some(1),
            round: Some(2),
            budget: Some(3),
            edge: Some("verdict_changes:code".to_owned()),
            source: Some("request-changes".to_owned()),
            at: Some("2026-12-20T10:00:00Z".to_owned()),
            file: Some("src/lib.rs".to_owned()),
            line: Some(42),
            note: "return the spawn error".to_owned(),
            disposition: None,
        };
        assert_eq!(finding.location().as_deref(), Some("src/lib.rs:42"));
        assert_eq!(finding.round_label().as_deref(), Some("round 2 of 3"));
        let label = finding.label();
        assert!(label.contains("step review"), "{label}");
        assert!(label.contains("task 01"), "{label}");
        assert!(label.contains("round 2 of 3"), "{label}");
        assert!(label.contains("src/lib.rs:42"), "{label}");
        assert!(label.contains("return the spawn error"), "{label}");
        assert!(
            !label.contains("invalid"),
            "no disposition is invented: {label}"
        );
        assert!(
            !label.contains("Needs attention"),
            "no lifecycle state is invented"
        );
        assert!(finding.meta().contains("request-changes"));

        // A disposition is shown only when the record itself carries it.
        let recorded = Finding {
            disposition: Some("invalid".to_owned()),
            ..finding
        };
        assert!(recorded.label().contains("recorded disposition invalid"));
    }

    #[test]
    fn review_bar_note_appears_only_for_a_real_review_archive() {
        assert_eq!(
            ReviewDelta::NoArchive {
                step: "review".to_owned()
            }
            .review_bar_note(),
            None
        );
        assert_eq!(ReviewDelta::NoReviewStep.review_bar_note(), None);
        let counted = ReviewDelta::CommitsSince {
            step: "review".to_owned(),
            round: 2,
            archive: "attempts/review-01-a1.md".to_owned(),
            head: "abcdef1234567890".to_owned(),
            branch: "agent/01-first".to_owned(),
            commits: 1,
        };
        let note = counted.review_bar_note().expect("a review note");
        assert!(note.contains("abcdef12"), "{note}");
        assert!(note.contains("1 commit since"), "{note}");
        assert!(!note.contains("attempts/") && !note.contains('`'), "{note}");
    }

    #[test]
    fn attempt_lines_read_cleanly_without_archive_paths_or_iso_clutter() {
        let record = AttemptRecord {
            step: "test".to_owned(),
            task: 1,
            source: "steps/test-task-01.md".to_owned(),
            canonical: true,
            round: None,
            attempt: 1,
            outcome: "passed".to_owned(),
            started: "2026-12-23T19:31:56Z".to_owned(),
            finished: "2026-12-23T19:32:22Z".to_owned(),
            duration_ms: 26084,
            command: Some("cargo test --locked".to_owned()),
            exit_code: Some(0),
            output: Some("ok".to_owned()),
        };
        assert_eq!(format_duration_ms(250), "250 ms");
        assert_eq!(format_duration_ms(4000), "4 s");
        assert_eq!(format_duration_ms(26084), "26.1 s");
        let lines = attempt_detail_lines(&record).join("\n");
        assert!(lines.contains("Attempt 1 · passed"), "{lines}");
        assert!(lines.contains("26.1 s"), "{lines}");
        assert!(
            lines.contains("19:31:56") && lines.contains("19:32:22"),
            "{lines}"
        );
        assert!(lines.contains("cargo test --locked"), "{lines}");
        assert!(lines.contains("Exit code: 0"), "{lines}");
        assert!(
            !lines.contains("steps/") && !lines.contains("Output"),
            "{lines}"
        );

        let compare = AttemptCompare {
            step: "test".to_owned(),
            task: 1,
            previous: AttemptSide::Missing {
                reason: "missing".to_owned(),
            },
            current: AttemptSide::Record(record),
        };
        let summary = attempt_summary_line(&compare);
        assert!(
            summary.contains("test") && summary.contains("attempt 1"),
            "{summary}"
        );
        assert!(
            summary.contains("passed") && summary.contains("26.1 s"),
            "{summary}"
        );
    }

    #[test]
    fn default_attempt_step_prefers_a_step_with_a_record_in_pinned_order() {
        let steps = vec![
            AttemptStep {
                id: "code".to_owned(),
                archives: 0,
                has_record: false,
            },
            AttemptStep {
                id: "review".to_owned(),
                archives: 2,
                has_record: true,
            },
        ];
        assert_eq!(default_attempt_step(&steps).as_deref(), Some("review"));
        let empty = vec![AttemptStep {
            id: "code".to_owned(),
            archives: 0,
            has_record: false,
        }];
        assert_eq!(default_attempt_step(&empty).as_deref(), Some("code"));
        assert_eq!(default_attempt_step(&[]), None);
    }
}
