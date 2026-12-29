//! The Run tab's Steps rail: the run's pinned workflow as grouped step rows.
//!
//! Groups derive from the pinned graph's kinds, dependencies and merge
//! references, never from step ids: a graph that does not fit at least two
//! phases falls back to one `Steps` group. Every step appears once, in the
//! workflow's own order. Rows show the real outcome, attention and a duration
//! only when step evidence recorded one; nothing here is persisted.

use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;
use std::rc::Rc;
use std::time::SystemTime;

use gpui::prelude::*;
use gpui::{
    AnyElement, Context, FontWeight, KeyDownEvent, MouseButton, Role, SharedString, Window, div,
    px, relative,
};
use gpui_kit::TestSupportExt as _;
use warp_flow_core::graph::{Step, StepKind, Workflow};
use warpui_kit_core::tooltip::tooltip_text;
use warpui_kit_core::{A11y as _, icon, motion};

use crate::store::{
    LaneView, Repair, Run, RunRow, RunState, Session, StepEvidence, StepState, StepView,
    outcome_state, parse_stamp,
};
use crate::theme;
use crate::ui::run_timing::{LiveProgress, local_clock};
use crate::ui::view_state::{RailView, TimelineMode};
use crate::ui::window::FlowApp;

use super::{count_word, duration_ms_words, kind_word, state_color, state_icon};

/// The width the collapsed rail keeps: enough for one glyph and its progress.
pub(crate) const MINI_RAIL_WIDTH: f32 = 56.;

/// The hover group one step row forms for its task-lane disclosure: the
/// chevron is drawn only while the row is hovered (or focused).
const RAIL_STEP_GROUP: &str = "rail-step";

/// One shared action behind a control's click and its Enter/Space key press,
/// so both paths run the identical logic once.
type RailAction = dyn Fn(&mut FlowApp, &mut Window, &mut Context<FlowApp>);

fn is_activate_key(event: &KeyDownEvent) -> bool {
    matches!(event.keystroke.key.as_str(), "enter" | "space" | " ")
}

/// Whether a per-task step's lane rows start open: as soon as at least one of
/// its tasks has work recorded while at least one task is still unfinished
/// (not done and not skipped). A step whose tasks have all finished folds
/// itself, and a step no task has reached yet stays folded too, so an opened
/// rail is not a column of "not run yet" rows.
pub(crate) fn lanes_open_by_default(step: &StepView) -> bool {
    let any_started = step.lanes.iter().any(|lane| {
        matches!(
            lane.state,
            StepState::Done | StepState::Running | StepState::Waiting | StepState::Failed
        )
    });
    let all_finished = step
        .lanes
        .iter()
        .all(|lane| matches!(lane.state, StepState::Done | StepState::Skipped));
    any_started && !all_finished
}

/// A workflow phase, in the rail's top-to-bottom order.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Phase {
    Plan,
    Build,
    Verify,
    Merge,
    Close,
}

impl Phase {
    const ALL: [Self; 5] = [
        Self::Plan,
        Self::Build,
        Self::Verify,
        Self::Merge,
        Self::Close,
    ];

    fn name(self) -> &'static str {
        match self {
            Self::Plan => "Plan",
            Self::Build => "Build",
            Self::Verify => "Verify",
            Self::Merge => "Merge",
            Self::Close => "Close",
        }
    }
}

/// One derived group: its display name and the step ids it holds, in workflow
/// order.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct RailGroup {
    pub(crate) name: String,
    pub(crate) step_ids: Vec<String>,
}

/// The run's rail groups: the pinned graph's phases, or one `Steps` fallback
/// for a graph that does not fit a phase classification (and for a run without
/// a readable pinned graph, whose rows come from the log).
pub(crate) fn groups(run: &Run) -> Vec<RailGroup> {
    if run.steps.is_empty() {
        return Vec::new();
    }
    let Some(workflow) = run.graph.as_ref() else {
        return vec![fallback_group(run)];
    };
    let Some(phases) = derive_phases(workflow) else {
        return vec![fallback_group(run)];
    };
    if run.steps.iter().any(|step| !phases.contains_key(&step.id)) {
        return vec![fallback_group(run)];
    }
    let mut groups: Vec<RailGroup> = Vec::new();
    for phase in Phase::ALL {
        let step_ids: Vec<String> = run
            .steps
            .iter()
            .filter(|step| phases.get(&step.id) == Some(&phase))
            .map(|step| step.id.clone())
            .collect();
        if !step_ids.is_empty() {
            groups.push(RailGroup {
                name: phase.name().to_owned(),
                step_ids,
            });
        }
    }
    if groups.len() < 2 {
        return vec![fallback_group(run)];
    }
    groups
}

fn fallback_group(run: &Run) -> RailGroup {
    RailGroup {
        name: "Steps".to_owned(),
        step_ids: run.steps.iter().map(|step| step.id.clone()).collect(),
    }
}

/// Classify every workflow step into a phase from the graph itself.
///
/// `None` means the graph does not fit the phase model well enough to label
/// its steps: the rail then shows one `Steps` group rather than inventing
/// phases for a custom workflow. Classification uses kinds, resolved
/// dependencies, merge references (`on_conflict`, `on_gate_failed`) and
/// back-edges; it never looks at a step's id or skill.
fn derive_phases(workflow: &Workflow) -> Option<BTreeMap<String, Phase>> {
    let by_id: BTreeMap<&str, &Step> = workflow
        .steps
        .iter()
        .map(|step| (step.id.as_str(), step))
        .collect();
    let ancestors: BTreeMap<&str, BTreeSet<String>> = workflow
        .steps
        .iter()
        .map(|step| (step.id.as_str(), ancestors_of(workflow, step)))
        .collect();

    // The merge phase is the merge step and the repair steps it names, because
    // those run inside the merge's own turn.
    let mut merge: BTreeSet<String> = BTreeSet::new();
    for step in &workflow.steps {
        if step.kind == StepKind::Merge {
            merge.insert(step.id.clone());
            for repair in [&step.on_conflict, &step.on_gate_failed]
                .into_iter()
                .flatten()
            {
                if by_id.contains_key(repair.as_str()) {
                    merge.insert(repair.clone());
                }
            }
        }
    }

    // Close is cleanup and everything downstream of a merge (the summary, the
    // result gate, the cleanup), except the merge's own named repairs.
    let mut close: BTreeSet<String> = workflow
        .steps
        .iter()
        .filter(|step| step.kind == StepKind::Cleanup)
        .map(|step| step.id.clone())
        .collect();
    loop {
        let before = close.len();
        for step in &workflow.steps {
            if merge.contains(&step.id) || close.contains(&step.id) {
                continue;
            }
            let Some(dependencies) = ancestors.get(step.id.as_str()) else {
                continue;
            };
            if dependencies
                .iter()
                .any(|dependency| merge.contains(dependency) || close.contains(dependency))
            {
                close.insert(step.id.clone());
            }
        }
        if close.len() == before {
            break;
        }
    }

    // A gate verifies. A harness step with a back-edge, or one downstream of a
    // verifier, is the review/verification side of Build rather than Build.
    let mut verify: BTreeSet<String> = BTreeSet::new();
    for step in &workflow.steps {
        if merge.contains(&step.id) || close.contains(&step.id) {
            continue;
        }
        if step.kind == StepKind::Gate || (step.kind == StepKind::Harness && !step.edges.is_empty())
        {
            verify.insert(step.id.clone());
        }
    }
    loop {
        let before = verify.len();
        for step in &workflow.steps {
            if merge.contains(&step.id)
                || close.contains(&step.id)
                || verify.contains(&step.id)
                || step.kind != StepKind::Harness
            {
                continue;
            }
            let Some(dependencies) = ancestors.get(step.id.as_str()) else {
                continue;
            };
            if dependencies
                .iter()
                .any(|dependency| verify.contains(dependency))
            {
                verify.insert(step.id.clone());
            }
        }
        if verify.len() == before {
            break;
        }
    }

    // Build is per-task harness work that is not a verification or part of the
    // merge/close turns.
    let build: BTreeSet<String> = workflow
        .steps
        .iter()
        .filter(|step| {
            step.kind == StepKind::Harness
                && step.per_task
                && !merge.contains(&step.id)
                && !close.contains(&step.id)
                && !verify.contains(&step.id)
        })
        .map(|step| step.id.clone())
        .collect();

    // What is left is the planning side: harness and question steps that do
    // not wait on build/verify work. A step after Build/Verify that is not a
    // gate or merge repair verifies the result.
    let mut phases: BTreeMap<String, Phase> = BTreeMap::new();
    for step in &workflow.steps {
        let phase = if merge.contains(&step.id) {
            Phase::Merge
        } else if close.contains(&step.id) {
            Phase::Close
        } else if verify.contains(&step.id) {
            Phase::Verify
        } else if build.contains(&step.id) {
            Phase::Build
        } else if step.kind == StepKind::Harness || step.kind == StepKind::Question {
            let dependencies = ancestors.get(step.id.as_str());
            let after_work = dependencies.is_some_and(|dependencies| {
                dependencies.iter().any(|dependency| {
                    build.contains(dependency)
                        || verify.contains(dependency)
                        || merge.contains(dependency)
                        || close.contains(dependency)
                })
            });
            if after_work {
                Phase::Verify
            } else {
                Phase::Plan
            }
        } else {
            return None;
        };
        phases.insert(step.id.clone(), phase);
    }

    let used: BTreeSet<Phase> = phases.values().copied().collect();
    (used.len() >= 2).then_some(phases)
}

/// Every enabled dependency of `step`, transitively, through the graph's own
/// resolver so an omitted `depends_on` and a disabled step read correctly.
fn ancestors_of(workflow: &Workflow, step: &Step) -> BTreeSet<String> {
    let mut seen = BTreeSet::new();
    let mut stack = workflow.resolve(step);
    while let Some(id) = stack.pop() {
        if !seen.insert(id.clone()) {
            continue;
        }
        if let Some(dependency) = workflow.step(&id) {
            stack.extend(workflow.resolve(dependency));
        }
    }
    seen
}

/// The real progress: `done` counts only `done` steps; skipped never counts.
pub(crate) fn progress(run: &Run) -> (usize, usize) {
    let done = run
        .steps
        .iter()
        .filter(|step| step.state == StepState::Done)
        .count();
    (done, run.steps.len())
}

/// The strip segment's tone: pending/skipped steps are quiet, never the bright
/// idle glyph colour that belongs on a label.
fn segment_color(state: StepState) -> gpui::Rgba {
    match state {
        StepState::Idle | StepState::Skipped => theme::line_strong(),
        other => state_color(other),
    }
}

/// The workflow rail's one-line state summary in the design's order.
fn workflow_summary(run: &Run) -> Vec<String> {
    let mut done = 0;
    let mut running = 0;
    let mut waiting = 0;
    let mut failed = 0;
    let mut skipped = 0;
    let mut not_run = 0;
    let mut held = 0;
    for step in &run.steps {
        match step.state {
            StepState::Done => done += 1,
            StepState::Running => running += 1,
            StepState::Waiting => waiting += 1,
            StepState::Failed => failed += 1,
            StepState::Skipped => skipped += 1,
            StepState::Idle => not_run += 1,
            StepState::Held => held += 1,
        }
    }
    let mut parts = Vec::new();
    for (count, label) in [
        (done, "done"),
        (running, "running"),
        (waiting, "waiting"),
        (failed, "failed"),
        (held, "held"),
        (skipped, "skipped"),
        (not_run, "not run yet"),
    ] {
        if count > 0 {
            parts.push(format!("{count} {label}"));
        }
    }
    parts
}

/// The trigger edges that point back to an ancestor: the workflow rail's
/// legend. A forward edge is already drawn as the graph's dependency and is
/// not a loop.
fn back_edges(workflow: &Workflow) -> Vec<String> {
    let mut edges = Vec::new();
    for step in &workflow.steps {
        let ancestors = ancestors_of(workflow, step);
        for edge in &step.edges {
            if ancestors.contains(&edge.to) {
                let label = format!("{} → {}", step.id, edge.to);
                if !edges.contains(&label) {
                    edges.push(label);
                }
            }
        }
    }
    edges
}

/// One 26 px compact icon button for the rail header. It is the same shape in both the
/// Steps and Workflow views: quiet glyph, hover wash, focus ring.
fn rail_icon_button(
    selector: &'static str,
    icon_path: &'static str,
    label: &'static str,
    cx: &mut Context<FlowApp>,
    on_activate: impl Fn(&mut FlowApp, &mut Window, &mut Context<FlowApp>) + 'static,
) -> AnyElement {
    let on_activate: Rc<RailAction> = Rc::new(on_activate);
    let click_activate = Rc::clone(&on_activate);
    div()
        .id(selector)
        .debug_selector(move || selector.into())
        .a11y_button(label)
        .test_support()
        .cursor_pointer()
        .tab_index(0)
        .focus_visible(|style| style.bg(theme::raised()))
        .flex()
        .items_center()
        .justify_center()
        .size(px(theme::scaled(26.)))
        .rounded(px(6.))
        .hover(|style| style.bg(theme::raised()))
        .on_click(cx.listener(move |this, _, window, cx| {
            click_activate(this, window, cx);
        }))
        .on_key_down(cx.listener(move |this, event: &KeyDownEvent, window, cx| {
            if is_activate_key(event) {
                on_activate(this, window, cx);
                cx.stop_propagation();
            }
        }))
        .child(icon(
            icon_path,
            px(theme::icon_small()),
            theme::text_muted(),
        ))
        .into_any_element()
}

fn current_step_id(run: &Run) -> Option<String> {
    let (step, _) = run.current_step_and_task();
    (step != "—" && !step.is_empty()).then_some(step)
}

/// A test-only bare run: the minimum `Run` a pure derivation needs.
#[cfg(test)]
pub(crate) fn bare_run() -> Run {
    Run {
        key: crate::store::RunKey {
            repo: PathBuf::from("/tmp/repo"),
            id: "demo".to_owned(),
        },
        dir: PathBuf::from("/tmp/repo/.scratch/demo"),
        has_run: true,
        title: "Demo".to_owned(),
        status: RunState::Running,
        column: crate::store::Column::Running,
        held_result: false,
        waiting_for_door: false,
        step: "code".to_owned(),
        workflow: "implement@7".to_owned(),
        attempts: 0,
        attempt_budget: None,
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

/// One derived event of the run ledger.
///
/// Every field comes from the scanned record (`run.md` rows, `steps/`
/// evidence, `repairs/`, `sessions/` and the pinned graph); nothing is
/// persisted and no missing fact is filled in. A missing time, duration,
/// session or commit renders as `—` or is left out.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct TimelineEvent {
    /// The recorded RFC 3339 UTC stamp (`at:` of a row, `started:` of a
    /// running attempt), or empty when absent.
    pub(crate) at: String,
    /// The local `HH:MM:SS` clock, or `—` when the stamp is missing.
    pub(crate) clock: String,
    pub(crate) step: String,
    pub(crate) task: Option<u32>,
    /// The row's attempt/round cell, when it carries one.
    pub(crate) round: Option<String>,
    /// The step's kind from the pinned graph, else from its evidence.
    pub(crate) kind: Option<StepKind>,
    /// The event's one-word category: `gate`, `step`, `question`, `merge`,
    /// `edge`, `cleanup`, `summary` or `running`.
    pub(crate) word: &'static str,
    /// What happened, in one phrase.
    pub(crate) title: String,
    /// Recorded facts only: duration, wait, exit code, session, commit, repair
    /// reason, live state.
    pub(crate) detail: Option<String>,
    pub(crate) state: StepState,
    /// Whether a live driver backs this event (only a running attempt can).
    pub(crate) live: bool,
    /// A record document this event can open, when it is a real file under a
    /// folder the Documents reader lists (`questions/`, `sessions/`,
    /// `repairs/`).
    pub(crate) artifact: Option<PathBuf>,
}

/// One Compact row: a step (and task) with its recorded attempts and work.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct CompactRow {
    pub(crate) step: String,
    pub(crate) task: Option<u32>,
    pub(crate) kind: Option<StepKind>,
    pub(crate) attempts: usize,
    pub(crate) latest: Option<String>,
    pub(crate) rounds: Vec<String>,
    pub(crate) recorded_ms: Option<u64>,
    pub(crate) state: StepState,
}

/// The task suffix for a timeline row: ` task 01`, or nothing.
fn timeline_task_suffix(task: Option<u32>) -> String {
    task.map_or_else(String::new, |task| format!(" task {task:02}"))
}

/// The step's kind: the pinned graph first, else the evidence's own `kind:`.
fn step_kind_of(run: &Run, step: &str) -> Option<StepKind> {
    if let Some(graph_step) = run.graph.as_ref().and_then(|graph| graph.step(step)) {
        return Some(graph_step.kind);
    }
    run.evidence
        .iter()
        .find(|evidence| evidence.step == step)
        .and_then(|evidence| match evidence.kind.as_str() {
            "gate" => Some(StepKind::Gate),
            "harness" => Some(StepKind::Harness),
            "question" => Some(StepKind::Question),
            "merge" => Some(StepKind::Merge),
            "summary" => Some(StepKind::Summary),
            "cleanup" => Some(StepKind::Cleanup),
            _ => None,
        })
}

/// The clock for one recorded stamp, `—` when it is absent or malformed.
fn event_clock(at: &str) -> String {
    parse_stamp(at)
        .map(local_clock)
        .unwrap_or_else(|| "—".to_owned())
}

/// A row's task cell as a task number (`-` is no task).
fn task_cell(cell: &str) -> Option<u32> {
    let cell = cell.trim();
    if cell.is_empty() || cell == "-" || cell == "—" {
        return None;
    }
    cell.parse::<u32>().ok()
}

/// The repair that belongs to one row: same step and task, and its attempt
/// or time matches the row.
fn repair_for_row<'a>(run: &'a Run, row: &RunRow, task: Option<u32>) -> Option<&'a Repair> {
    let row_round = row.attempt.trim().parse::<u32>().ok();
    run.repairs.iter().rev().find(|repair| {
        let repair_task = task_cell(repair.task.as_deref().unwrap_or(""));
        repair.step == row.step
            && repair_task == task
            && (row_round
                .is_some_and(|round| repair.attempt.trim().parse::<u32>().ok() == Some(round))
                || (!repair.at.trim().is_empty() && repair.at.trim() == row.at.trim()))
    })
}

/// The session record for one step and task, newest first.
fn session_for<'a>(run: &'a Run, step: &str, task: Option<u32>) -> Option<&'a Session> {
    run.sessions.iter().rev().find(|session| {
        session.step == step && task_cell(session.task.as_deref().unwrap_or("")) == task
    })
}

/// The latest terminal evidence for one row, matched by durable round first,
/// then by window attempt. A mismatch is left unmatched rather than borrowing
/// another attempt's duration.
fn evidence_for_row<'a>(
    run: &'a Run,
    row: &RunRow,
    task: Option<u32>,
) -> Option<(usize, &'a StepEvidence)> {
    let round = row.attempt.trim().parse::<u32>().ok()?;
    // The evidence must describe the same outcome category as the row: a
    // question's `waiting` row never borrows its later `done` attempt's wait,
    // and a `sent-back` edge row never borrows a real attempt's duration.
    let matching = |evidence: &StepEvidence| {
        evidence.step == row.step
            && evidence.task == task
            && evidence.outcome != "running"
            && outcome_state(&evidence.outcome) == outcome_state(&row.outcome)
    };
    run.evidence
        .iter()
        .enumerate()
        .filter(|(_, evidence)| matching(evidence) && evidence.round == Some(round))
        .max_by(|(_, left), (_, right)| left.started.cmp(&right.started))
        .or_else(|| {
            run.evidence
                .iter()
                .enumerate()
                .filter(|(_, evidence)| matching(evidence) && evidence.attempt == round)
                .max_by(|(_, left), (_, right)| left.started.cmp(&right.started))
        })
}

/// The first non-empty repair line, bounded so one event never becomes a
/// paragraph.
fn repair_reason(repair: &Repair) -> Option<String> {
    let line = repair
        .summary
        .lines()
        .map(str::trim)
        .find(|line| !line.is_empty())?;
    Some(clip_words(line, 160))
}

fn clip_words(text: &str, limit: usize) -> String {
    if text.chars().count() <= limit {
        return text.to_owned();
    }
    let mut clipped: String = text.chars().take(limit).collect();
    clipped.push('…');
    clipped
}

/// A recorded duration for one step/task, `—` when evidence records none.
fn recorded_duration(evidence: Option<&StepEvidence>, kind: Option<StepKind>) -> Option<String> {
    let evidence = evidence?;
    let ms = if kind == Some(StepKind::Question) {
        evidence
            .waited_ms
            .filter(|waited| *waited > 0)
            .unwrap_or(evidence.duration_ms)
    } else {
        evidence.duration_ms
    };
    (ms > 0).then(|| duration_ms_words(ms))
}

/// The run's derived timeline in chronological order.
///
/// Rows give the chronology; the matching latest evidence adds the recorded
/// duration, exit code, session and commit; a matching repair adds the
/// engine's own reason and its openable path; sessions add their openable
/// transcript. Evidence with no row (an old or partial record) becomes its
/// own event, and an in-flight attempt is added as a running event whose
/// elapsed and session are live only while `driven` is true.
pub(crate) fn timeline(run: &Run, driven: bool, now: SystemTime) -> Vec<TimelineEvent> {
    let mut events = Vec::new();
    let mut matched: BTreeSet<usize> = BTreeSet::new();
    for row in &run.rows {
        let task = task_cell(&row.task);
        let kind = step_kind_of(run, &row.step);
        let evidence = evidence_for_row(run, row, task);
        if let Some((index, _)) = evidence {
            matched.insert(index);
        }
        events.push(event_from_row(
            run,
            row,
            task,
            kind,
            evidence.map(|(_, evidence)| evidence),
        ));
    }
    for (index, evidence) in run.evidence.iter().enumerate() {
        if matched.contains(&index) {
            continue;
        }
        let kind = step_kind_of(run, &evidence.step);
        let progress = LiveProgress::read(run, evidence, driven, now);
        if evidence.outcome == "running" {
            events.push(running_event(run, evidence, kind, progress));
            continue;
        }
        // A terminal evidence with no row: an older or partial record still
        // keeps its real attempt facts. Its recorded time is the finish when
        // recorded, else the start.
        let at = if !evidence.finished.trim().is_empty() {
            evidence.finished.clone()
        } else {
            evidence.started.clone()
        };
        let (title, word) = evidence_title(kind, &evidence.outcome);
        events.push(TimelineEvent {
            clock: event_clock(&at),
            at,
            step: evidence.step.clone(),
            task: evidence.task,
            round: evidence.round.map(|round| round.to_string()),
            kind,
            word,
            title,
            detail: evidence_detail(run, evidence, kind, None),
            state: outcome_state(&evidence.outcome),
            live: false,
            artifact: session_for(run, &evidence.step, evidence.task)
                .map(|session| session.path.clone()),
        });
    }
    events.sort_by(|left, right| {
        let left_at = parse_stamp(&left.at);
        let right_at = parse_stamp(&right.at);
        match (left_at, right_at) {
            (Some(left_at), Some(right_at)) => left_at.cmp(&right_at),
            (Some(_), None) => std::cmp::Ordering::Less,
            (None, Some(_)) => std::cmp::Ordering::Greater,
            (None, None) => std::cmp::Ordering::Equal,
        }
    });
    events
}

/// The phrase and category for one outcome word.
fn evidence_title(kind: Option<StepKind>, outcome: &str) -> (String, &'static str) {
    if let Some(rest) = outcome.strip_prefix("sent-back:") {
        let (to, trigger) = rest.split_once(':').unwrap_or((rest, ""));
        let title = if trigger.is_empty() {
            format!("sent back to {to}")
        } else {
            format!("sent back to {to} ({trigger})")
        };
        return (title, "edge");
    }
    match (kind, outcome) {
        (Some(StepKind::Gate), "passed") | (_, "passed") => ("gate passed".to_owned(), "gate"),
        (Some(StepKind::Gate), "failed" | "gate-failed") => ("gate failed".to_owned(), "gate"),
        (Some(StepKind::Gate), "timed-out") => ("gate timed out".to_owned(), "gate"),
        (Some(StepKind::Gate), other) => (format!("gate {other}"), "gate"),
        (_, "waiting") => {
            let title = match kind {
                Some(StepKind::Question) => "waiting for your answer".to_owned(),
                Some(StepKind::Merge) => "waiting on the merge queue".to_owned(),
                Some(StepKind::Harness) => "session asked a question".to_owned(),
                _ => "waiting on you".to_owned(),
            };
            (title, "question")
        }
        (Some(StepKind::Question), "done") => ("answered".to_owned(), "question"),
        (Some(StepKind::Merge), "done") => ("merged".to_owned(), "merge"),
        (Some(StepKind::Cleanup), "done") => ("cleaned up".to_owned(), "cleanup"),
        (Some(StepKind::Summary), "done") => ("summary written".to_owned(), "summary"),
        (_, "done") => ("step done".to_owned(), "step"),
        (_, "skipped") => ("skipped".to_owned(), "step"),
        (_, "failed") => ("step failed".to_owned(), "step"),
        (_, "blocked") => ("step blocked".to_owned(), "step"),
        (_, "timed-out") => ("step timed out".to_owned(), "step"),
        (_, "conflicted") => ("merge conflicted".to_owned(), "merge"),
        (_, "dirty") => ("checkout was dirty".to_owned(), "merge"),
        (_, other) => (other.to_owned(), "step"),
    }
}

/// The recorded facts of one row event.
fn event_from_row(
    run: &Run,
    row: &RunRow,
    task: Option<u32>,
    kind: Option<StepKind>,
    evidence: Option<&StepEvidence>,
) -> TimelineEvent {
    let (title, word) = evidence_title(kind, &row.outcome);
    let repair = repair_for_row(run, row, task);
    let session = session_for(run, &row.step, task);
    let state = if word == "edge" {
        StepState::Idle
    } else {
        outcome_state(&row.outcome)
    };
    let artifact = if let Some(repair) = repair {
        Some(repair.path.clone())
    } else if let Some(session) = session {
        Some(session.path.clone())
    } else if row.outcome == "waiting" {
        run.question
            .as_ref()
            .filter(|question| question.asked_by == row.step)
            .map(|question| question.path.clone())
    } else {
        None
    };
    TimelineEvent {
        clock: event_clock(&row.at),
        at: row.at.clone(),
        step: row.step.clone(),
        task,
        round: Some(row.attempt.clone()).filter(|round| !round.trim().is_empty() && round != "-"),
        kind,
        word,
        title,
        detail: evidence_detail(
            run,
            evidence.unwrap_or(&StepEvidence::default()),
            kind,
            repair,
        ),
        state,
        live: false,
        artifact,
    }
}

/// The recorded facts under one event: duration/wait, exit code, session,
/// commit and the repair's own reason.
fn evidence_detail(
    run: &Run,
    evidence: &StepEvidence,
    kind: Option<StepKind>,
    repair: Option<&Repair>,
) -> Option<String> {
    let _ = run;
    let mut parts: Vec<String> = Vec::new();
    // The attempt's real start clock, when the evidence recorded one: a row's
    // `at:` is when the outcome was logged, so this is the only honest start a
    // finished attempt keeps in the canonical evidence.
    if !evidence.started.trim().is_empty() {
        parts.push(format!("started {}", event_clock(&evidence.started)));
    }
    if let Some(words) = recorded_duration(Some(evidence), kind) {
        if kind == Some(StepKind::Question) {
            parts.push(format!("waited {words}"));
        } else {
            parts.push(format!("duration {words}"));
        }
    }
    if let Some(code) = evidence.exit_code {
        parts.push(format!("exit {code}"));
    }
    if let Some(session) = evidence
        .session
        .as_deref()
        .map(str::trim)
        .filter(|session| !session.is_empty())
    {
        parts.push(format!("session {session}"));
    }
    if let Some(commit) = evidence
        .commit
        .as_deref()
        .map(str::trim)
        .filter(|commit| !commit.is_empty())
    {
        parts.push(format!(
            "commit {}",
            commit.chars().take(12).collect::<String>()
        ));
    }
    if let Some(reason) = repair.and_then(repair_reason) {
        parts.push(reason);
    }
    if evidence.outcome == "running"
        && let Some(status) = evidence
            .progress_status
            .as_deref()
            .map(str::trim)
            .filter(|status| !status.is_empty())
    {
        parts.push(status.to_owned());
    }
    (!parts.is_empty()).then(|| parts.join(" · "))
}

/// One in-flight attempt as a running event.
fn running_event(
    run: &Run,
    evidence: &StepEvidence,
    kind: Option<StepKind>,
    progress: Option<LiveProgress>,
) -> TimelineEvent {
    let (title, word) = match kind {
        Some(StepKind::Gate) => ("running the gate".to_owned(), "gate"),
        Some(StepKind::Merge) => ("merging the queue".to_owned(), "merge"),
        Some(StepKind::Summary) => ("writing the closing report".to_owned(), "summary"),
        Some(StepKind::Cleanup) => ("cleaning up worktrees".to_owned(), "cleanup"),
        Some(StepKind::Question) => ("asking for your answer".to_owned(), "question"),
        _ => ("running".to_owned(), "step"),
    };
    let detail = match &progress {
        Some(progress) => progress.words(),
        None => {
            let mut line = format!(
                "Last known state: started {}",
                event_clock(&evidence.started)
            );
            if let Some(session) = evidence
                .session
                .as_deref()
                .map(str::trim)
                .filter(|session| !session.is_empty())
            {
                line.push_str(&format!(" · session {session}"));
            }
            if let Some(status) = evidence
                .progress_status
                .as_deref()
                .map(str::trim)
                .filter(|status| !status.is_empty())
            {
                line.push_str(&format!(" · {status}"));
            }
            if let Some(at) = evidence
                .progress_at
                .as_deref()
                .map(str::trim)
                .filter(|at| !at.is_empty())
            {
                line.push_str(&format!(" at {}", event_clock(at)));
            }
            line.push_str(&format!(" · run is {}", run.status.as_str()));
            line
        }
    };
    TimelineEvent {
        clock: event_clock(&evidence.started),
        at: evidence.started.clone(),
        step: evidence.step.clone(),
        task: evidence.task,
        round: evidence.round.map(|round| round.to_string()),
        kind,
        word,
        title,
        detail: Some(detail),
        state: StepState::Running,
        live: progress.as_ref().is_some_and(|progress| progress.live),
        artifact: None,
    }
}

/// The Compact view: every step (and per-task lane) with its recorded
/// attempts, rounds, work and latest outcome.
pub(crate) fn compact(run: &Run, events: &[TimelineEvent]) -> Vec<CompactRow> {
    let mut order: Vec<String> = run.steps.iter().map(|step| step.id.clone()).collect();
    for event in events {
        if !order.contains(&event.step) {
            order.push(event.step.clone());
        }
    }
    let mut rows = Vec::new();
    for step in order {
        let step_view = run.steps.iter().find(|view| view.id == step);
        let mut tasks: Vec<Option<u32>> = Vec::new();
        if let Some(view) = step_view.filter(|view| view.per_task) {
            let mut numbers: Vec<u32> = view.lanes.iter().map(|lane| lane.number).collect();
            for event in events.iter().filter(|event| event.step == step) {
                if let Some(task) = event.task
                    && !numbers.contains(&task)
                {
                    numbers.push(task);
                }
            }
            numbers.sort();
            tasks.extend(numbers.into_iter().map(Some));
        } else {
            tasks.push(None);
        }
        let kind = step_kind_of(run, &step);
        for task in tasks {
            let matching_rows: Vec<&RunRow> = run
                .rows
                .iter()
                .filter(|row| row.step == step && task_cell(&row.task) == task)
                .collect();
            let attempts = matching_rows
                .iter()
                .filter(|row| crate::store::is_attempt_row(row))
                .count();
            let latest = matching_rows.last().map(|row| row.outcome.clone());
            let mut rounds: Vec<String> = Vec::new();
            for row in &matching_rows {
                let round = row.attempt.trim();
                if !round.is_empty() && round != "-" && !rounds.iter().any(|known| known == round) {
                    rounds.push(round.to_owned());
                }
            }
            let recorded: u64 = run
                .evidence
                .iter()
                .filter(|evidence| evidence.step == step && evidence.task == task)
                .map(|evidence| {
                    evidence
                        .duration_ms
                        .saturating_add(evidence.waited_ms.unwrap_or(0))
                })
                .fold(0, u64::saturating_add);
            let state = step_view.map(|view| view.state).unwrap_or_else(|| {
                events
                    .iter()
                    .rev()
                    .find(|event| event.step == step && event.task == task)
                    .map(|event| event.state)
                    .unwrap_or(StepState::Idle)
            });
            rows.push(CompactRow {
                step: step.clone(),
                task,
                kind,
                attempts,
                latest,
                rounds,
                recorded_ms: (recorded > 0).then_some(recorded),
                state,
            });
        }
    }
    rows
}

/// One Raw record line: the row's five cells and the step/task it names.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct RawRow {
    pub(crate) line: String,
    pub(crate) step: Option<String>,
    pub(crate) task: Option<u32>,
}

/// The Raw view: the run record's own log table lines, reconstructed from the
/// scanned rows (and the front-matter facts the scan keeps), never invented.
pub(crate) fn raw_record(run: &Run) -> Vec<RawRow> {
    let mut lines = Vec::new();
    lines.push(RawRow {
        line: format!("status: {}", run.status.as_str()),
        step: None,
        task: None,
    });
    if !run.workflow.trim().is_empty() && run.workflow.trim() != "—" {
        lines.push(RawRow {
            line: format!("workflow: {}", run.workflow),
            step: None,
            task: None,
        });
    }
    if let Some(budget) = run.attempt_budget {
        lines.push(RawRow {
            line: format!("max_attempts: {budget}"),
            step: None,
            task: None,
        });
    }
    if !run.step.trim().is_empty() && run.step.trim() != "—" {
        lines.push(RawRow {
            line: format!("running: {}", run.step),
            step: None,
            task: None,
        });
    }
    lines.push(RawRow {
        line: "| Step | Task | Attempt | Outcome | At |".to_owned(),
        step: None,
        task: None,
    });
    for row in &run.rows {
        lines.push(RawRow {
            line: format!(
                "| {} | {} | {} | {} | {} |",
                row.step, row.task, row.attempt, row.outcome, row.at
            ),
            step: Some(row.step.clone()),
            task: task_cell(&row.task),
        });
    }
    lines
}

/// The task lanes a `per_task` step has in flight, as `task 02 · task 04`.
///
/// A running step's row says which tasks are actually working instead of
/// repeating the state word the spinner already carries: two lanes of one
/// step run in parallel, and the row is the only place the rail can name
/// them. An empty answer means the record named the step without a task
/// suffix, or the step is not per task.
pub(crate) fn running_lane_label(step: &StepView) -> Option<String> {
    if !step.per_task {
        return None;
    }
    let numbers: Vec<String> = step
        .lanes
        .iter()
        .filter(|lane| lane.state == StepState::Running)
        .map(|lane| format!("task {:02}", lane.number))
        .collect();
    (!numbers.is_empty()).then(|| numbers.join(" · "))
}

/// The attention word a row carries, if any: running/waiting/failed steps,
/// and the step a paused run stopped on.
pub(crate) fn step_attention(run: &Run, step: &StepView) -> Option<&'static str> {
    if run.status == RunState::Paused && current_step_id(run).as_deref() == Some(step.id.as_str()) {
        return Some("paused");
    }
    match step.state {
        StepState::Running => Some("running"),
        StepState::Waiting => Some("waiting"),
        StepState::Failed => Some("failed"),
        StepState::Held => Some("held"),
        StepState::Done | StepState::Idle | StepState::Skipped => None,
    }
}

fn latest_outcome<'a>(run: &'a Run, step: &StepView) -> Option<&'a str> {
    run.rows
        .iter()
        .rev()
        .find(|row| row.step == step.id)
        .map(|row| row.outcome.as_str())
}

fn dependency_wait(run: &Run, step: &StepView) -> Option<String> {
    let workflow = run.graph.as_ref()?;
    let graph_step = workflow.step(&step.id)?;
    let waiting: Vec<String> = workflow
        .resolve(graph_step)
        .into_iter()
        .filter(|dependency| {
            run.steps.iter().any(|candidate| {
                &candidate.id == dependency
                    && !matches!(candidate.state, StepState::Done | StepState::Skipped)
            })
        })
        .collect();
    (!waiting.is_empty()).then(|| waiting.join(", "))
}

/// The human outcome of one step, from the real state and log row.
pub(crate) fn step_outcome(run: &Run, step: &StepView) -> String {
    let latest = latest_outcome(run, step);
    outcome_text(run, step, step.state, latest)
}

/// The human outcome line shared by the rail row and the selected step's
/// header. The engine records words like `done`; the screen names what that
/// outcome means for the canonical steps, and falls back to the recorded word
/// for a custom workflow's steps. Nothing here invents data: every sentence
/// follows the real state, the pinned id and the run's real task count.
pub(crate) fn outcome_text(
    run: &Run,
    step: &StepView,
    state: StepState,
    latest: Option<&str>,
) -> String {
    let latest = latest.filter(|outcome| outcome_state(outcome) == state);
    let tasks = run.tasks_total;
    let tasks_word = count_word(tasks, "task");
    match state {
        StepState::Skipped => "skipped".to_owned(),
        StepState::Idle => dependency_wait(run, step)
            .map(|waiting| format!("waits for {waiting}"))
            .unwrap_or_else(|| "not run yet".to_owned()),
        StepState::Waiting => {
            if step.kind == Some(StepKind::Question) {
                match run
                    .question
                    .as_ref()
                    .filter(|question| question.asked_by == step.id)
                    .map(|question| question.asked_by.as_str())
                {
                    Some("approve-plan") => "waiting for your plan approval".to_owned(),
                    Some("approve-result") => "waiting for your result approval".to_owned(),
                    Some(_) => "waiting for your answer".to_owned(),
                    None => "waiting for you".to_owned(),
                }
            } else if step.kind == Some(StepKind::Merge) {
                "waiting for your answer on the queue".to_owned()
            } else {
                "waiting for you".to_owned()
            }
        }
        StepState::Running => match step.kind {
            Some(StepKind::Question) => "asking for your answer".to_owned(),
            Some(StepKind::Gate) => {
                // A gate can already have a failed attempt behind it while the
                // step is still the run's current one; keep that real word.
                if latest_outcome(run, step)
                    .is_some_and(|outcome| outcome_state(outcome) == StepState::Failed)
                {
                    latest_outcome(run, step)
                        .unwrap_or("gate-failed")
                        .to_owned()
                } else {
                    "running the gate".to_owned()
                }
            }
            Some(StepKind::Merge) => "merging the queue".to_owned(),
            Some(StepKind::Summary) => "writing the closing report".to_owned(),
            Some(StepKind::Cleanup) => "removing the task worktrees".to_owned(),
            _ => latest.unwrap_or("running").to_owned(),
        },
        StepState::Failed => latest.unwrap_or("failed").to_owned(),
        StepState::Done => done_outcome(run, step, latest, tasks, &tasks_word),
        StepState::Held => "held until you approve the result".to_owned(),
    }
}

/// The done-state sentence for the canonical steps; a custom id keeps the
/// recorded outcome instead of a fixture phrase.
fn done_outcome(
    _run: &Run,
    step: &StepView,
    latest: Option<&str>,
    tasks: usize,
    tasks_word: &str,
) -> String {
    match step.kind {
        Some(StepKind::Question) => match step.id.as_str() {
            "approve-plan" | "approve-result" => "answered".to_owned(),
            _ => latest.unwrap_or("answered").to_owned(),
        },
        Some(StepKind::Harness) => match step.id.as_str() {
            "analyze" if tasks > 0 => format!("wrote spec.md · {tasks_word}"),
            "analyze" => "wrote spec.md".to_owned(),
            "code" if tasks > 0 => format!("{tasks_word} written in worktrees"),
            "code" => "work written in worktrees".to_owned(),
            "review" if tasks > 0 => format!("{tasks_word} reviewed"),
            "review" => "reviewed".to_owned(),
            "summary" => "wrote summary.md".to_owned(),
            "resolve-conflict" if tasks > 0 => format!("{tasks_word} repaired"),
            "resolve-conflict" => "repaired".to_owned(),
            "fix-gates" if tasks > 0 => format!("{tasks_word} fixed"),
            "fix-gates" => "fixed".to_owned(),
            _ => latest.unwrap_or("done").to_owned(),
        },
        Some(StepKind::Gate) => match step.id.as_str() {
            "fmt" if tasks > 0 => format!("{tasks_word} formatted cleanly"),
            "fmt" => "formatted cleanly".to_owned(),
            "format" if tasks > 0 => format!("{tasks_word} formatted cleanly"),
            "format" => "formatted cleanly".to_owned(),
            "clippy" if tasks > 0 => format!("{tasks_word} clippy-clean"),
            "clippy" => "clippy-clean".to_owned(),
            "lint" if tasks > 0 => format!("{tasks_word} lint-clean"),
            "lint" => "lint-clean".to_owned(),
            "test" if tasks > 0 => format!("{tasks_word} passed"),
            "test" => "tests passed".to_owned(),
            "bump" => "version bumped on main".to_owned(),
            "version" => "version checked".to_owned(),
            _ => latest.unwrap_or("passed").to_owned(),
        },
        Some(StepKind::Merge) if tasks > 0 => format!("merged {tasks_word} into main"),
        Some(StepKind::Merge) => "merged into main".to_owned(),
        Some(StepKind::Summary) => "wrote summary.md".to_owned(),
        Some(StepKind::Cleanup) if tasks > 0 => format!("removed {tasks_word} and branches"),
        Some(StepKind::Cleanup) => "removed worktrees and branches".to_owned(),
        None => latest.unwrap_or("done").to_owned(),
    }
}

/// A step's recorded duration from its evidence files. For a per-task step the
/// longest task attempt is shown; a step with no recorded evidence draws no
/// duration, never a span between unrelated timestamps.
pub(crate) fn step_duration(run: &Run, step: &StepView) -> Option<String> {
    run.evidence
        .iter()
        .filter(|evidence| evidence.step == step.id && evidence.kind != "question")
        .map(|evidence| evidence.duration_ms)
        .max()
        .map(duration_ms_words)
}

/// What the pinned graph says runs next: the first not-run step whose
/// dependencies are done/skipped, or the running step it waits on.
pub(crate) fn next_step(run: &Run) -> Option<&StepView> {
    let workflow = run.graph.as_ref()?;
    let current = current_step_id(run);
    let current_running = current.as_ref().is_some_and(|current| {
        run.steps
            .iter()
            .any(|step| step.id == *current && step.state == StepState::Running)
    });
    let complete: BTreeSet<&str> = run
        .steps
        .iter()
        .filter(|step| matches!(step.state, StepState::Done | StepState::Skipped))
        .map(|step| step.id.as_str())
        .collect();
    run.steps.iter().find(|step| {
        if current.as_deref() == Some(step.id.as_str()) || step.state != StepState::Idle {
            return false;
        }
        let Some(graph_step) = workflow.step(&step.id) else {
            return false;
        };
        workflow.resolve(graph_step).iter().all(|dependency| {
            complete.contains(dependency.as_str())
                || (current_running && current.as_deref() == Some(dependency.as_str()))
        })
    })
}

impl FlowApp {
    /// The rail beside the Run tab's main column: the grouped Steps, or the
    /// 56 px mini rail when the session collapsed it.
    pub(crate) fn render_run_rail(
        &self,
        run: &Run,
        selected: Option<&str>,
        width: f32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        if self.view_state.rail_collapsed() {
            return self.render_mini_rail(run, selected, window, cx);
        }
        let (done, total) = progress(run);
        let view = self.view_state.rail_view(&run.key);
        let mut root = div()
            .id("flow-run-rail")
            .debug_selector(|| "flow-run-rail".into())
            .flex()
            .flex_col()
            .flex_shrink_0()
            .w(px(width))
            .h_full()
            .min_h_0()
            .bg(theme::window_chrome())
            .border_l_1()
            .border_color(theme::hairline());

        let mut content = div()
            .id("flow-run-workflow")
            .debug_selector(|| "flow-run-workflow".into())
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .w_full();

        let key = run.key.clone();
        let mut header = div()
            .flex()
            .items_center()
            .gap(px(8.))
            .w_full()
            .min_h(px(theme::scaled(40.)))
            .pl(px(theme::scaled(16.)))
            .pr(px(theme::scaled(10.)))
            .border_b_1()
            .border_color(theme::border_light());

        let collapse = rail_icon_button(
            "flow-rail-collapse",
            "icons/icon-panel-left.svg",
            "Collapse the Steps rail",
            cx,
            |this, _, cx| {
                this.view_state.set_rail_collapsed(true);
                cx.notify();
            },
        );

        let timeline_mode = self.view_state.timeline_mode(&run.key);
        let timeline_events = if view == RailView::Timeline {
            timeline(run, self.run_active(run), SystemTime::now())
        } else {
            Vec::new()
        };

        match view {
            RailView::Steps => {
                header = header
                    .child(
                        div()
                            .text_size(px(theme::font_control()))
                            .font_weight(FontWeight::SEMIBOLD)
                            .line_height(relative(1.3))
                            .text_color(theme::text())
                            .child("Steps"),
                    )
                    .child(
                        div()
                            .id("flow-rail-progress")
                            .debug_selector(|| "flow-rail-progress".into())
                            .role(Role::Status)
                            .aria_label(format!("{done} / {total} done"))
                            .test_support()
                            .flex_shrink_0()
                            .text_size(px(theme::font_micro()))
                            .text_color(theme::text_muted())
                            .child(format!("{done} / {total} done")),
                    )
                    .child(div().flex_1());
                let timeline_key = key.clone();
                let timeline_button = rail_icon_button(
                    "flow-rail-mode-timeline",
                    "icons/icon-clock.svg",
                    "Show timeline",
                    cx,
                    move |this, _, cx| {
                        this.view_state
                            .set_rail_view(&timeline_key, RailView::Timeline);
                        cx.notify();
                    },
                );
                let graph_key = key;
                let graph = rail_icon_button(
                    "flow-rail-mode-workflow",
                    "icons/icon-chart.svg",
                    "Show flow",
                    cx,
                    move |this, _, cx| {
                        this.view_state
                            .set_rail_view(&graph_key, RailView::Workflow);
                        cx.notify();
                    },
                );
                header = header
                    .child(
                        div()
                            .debug_selector(|| "flow-rail-mode".into())
                            .flex()
                            .items_center()
                            .child(timeline_button)
                            .child(graph),
                    )
                    .child(collapse);
                content = content.child(header);

                // One 4 px segment per pinned step: a real state strip, not a fill.
                let mut segments = div()
                    .debug_selector(|| "flow-rail-segments".into())
                    .flex()
                    .items_center()
                    .gap(px(2.))
                    .w_full()
                    .px(px(theme::scaled(16.)))
                    .pt(px(theme::scaled(8.)))
                    .pb(px(theme::scaled(10.)));
                for step in &run.steps {
                    let selector = format!("flow-rail-segment-{}", step.id);
                    let outcome = step_outcome(run, step);
                    segments = segments.child(
                        div()
                            .id(SharedString::from(selector.clone()))
                            .debug_selector(move || selector.clone())
                            .role(Role::Status)
                            .aria_label(format!("{} segment: {}", step.id, outcome))
                            .test_support()
                            .flex_1()
                            .min_w(px(2.))
                            .h(px(theme::scaled(4.)))
                            .bg(segment_color(step.state)),
                    );
                }
                content = content.child(segments);
            }
            RailView::Workflow => {
                let revision = run
                    .graph
                    .as_ref()
                    .map(|graph| graph.revision.to_string())
                    .or_else(|| {
                        run.workflow
                            .rsplit_once('@')
                            .map(|(_, revision)| revision.trim().to_owned())
                    });
                let meta = match revision {
                    Some(revision) => format!("{total} steps · rev {revision}"),
                    None => format!("{total} steps"),
                };
                header = header
                    .child(
                        div()
                            .text_size(px(theme::font_control()))
                            .font_weight(FontWeight::SEMIBOLD)
                            .line_height(relative(1.3))
                            .text_color(theme::text())
                            .child("Flow"),
                    )
                    .child(
                        div()
                            .flex_shrink_0()
                            .text_size(px(theme::font_micro()))
                            .text_color(theme::text_muted())
                            .child(meta),
                    )
                    .child(div().flex_1())
                    .child(self.render_rail_template(run, cx));
                let timeline_key = key.clone();
                let timeline_button = rail_icon_button(
                    "flow-rail-mode-timeline",
                    "icons/icon-clock.svg",
                    "Show timeline",
                    cx,
                    move |this, _, cx| {
                        this.view_state
                            .set_rail_view(&timeline_key, RailView::Timeline);
                        cx.notify();
                    },
                );
                let steps_key = key;
                let steps = rail_icon_button(
                    "flow-rail-mode-steps",
                    "icons/icon-list.svg",
                    "Back to steps",
                    cx,
                    move |this, _, cx| {
                        this.view_state.set_rail_view(&steps_key, RailView::Steps);
                        cx.notify();
                    },
                );
                header = header
                    .child(
                        div()
                            .debug_selector(|| "flow-rail-mode".into())
                            .flex()
                            .items_center()
                            .child(timeline_button)
                            .child(steps),
                    )
                    .child(collapse);
                content = content.child(header);
            }
            RailView::Timeline => {
                let meta = count_word(timeline_events.len(), "event");
                header = header
                    .child(
                        div()
                            .text_size(px(theme::font_control()))
                            .font_weight(FontWeight::SEMIBOLD)
                            .line_height(relative(1.3))
                            .text_color(theme::text())
                            .child("Timeline"),
                    )
                    .child(
                        div()
                            .id("flow-rail-timeline-count")
                            .debug_selector(|| "flow-rail-timeline-count".into())
                            .role(Role::Status)
                            .aria_label(format!("{meta} in the timeline"))
                            .test_support()
                            .flex_shrink_0()
                            .text_size(px(theme::font_micro()))
                            .text_color(theme::text_muted())
                            .child(meta),
                    )
                    .child(div().flex_1());
                let flow_key = key.clone();
                let flow = rail_icon_button(
                    "flow-rail-mode-workflow",
                    "icons/icon-chart.svg",
                    "Show flow",
                    cx,
                    move |this, _, cx| {
                        this.view_state.set_rail_view(&flow_key, RailView::Workflow);
                        cx.notify();
                    },
                );
                let steps_key = key;
                let steps = rail_icon_button(
                    "flow-rail-mode-steps",
                    "icons/icon-list.svg",
                    "Back to steps",
                    cx,
                    move |this, _, cx| {
                        this.view_state.set_rail_view(&steps_key, RailView::Steps);
                        cx.notify();
                    },
                );
                header = header
                    .child(
                        div()
                            .debug_selector(|| "flow-rail-mode".into())
                            .flex()
                            .items_center()
                            .child(flow)
                            .child(steps),
                    )
                    .child(collapse);
                content = content.child(header);
            }
        }

        if view == RailView::Workflow {
            content = content.child(self.render_rail_graph(run, selected, cx));
        } else if view == RailView::Timeline {
            content = content.child(self.render_timeline(
                run,
                &timeline_events,
                timeline_mode,
                selected,
                window,
                cx,
            ));
        } else {
            let groups = groups(run);
            let mut list = div()
                .id("flow-rail-list")
                .debug_selector(|| "flow-rail-list".into())
                .flex()
                .flex_col()
                .flex_1()
                .min_h_0()
                .overflow_y_scroll()
                .py(px(4.));
            if groups.is_empty() {
                list = list.child(
                    div()
                        .id("flow-rail-empty")
                        .debug_selector(|| "flow-rail-empty".into())
                        .px(px(12.))
                        .py(px(10.))
                        .text_size(px(theme::font_sub()))
                        .text_color(theme::text_muted())
                        .child("No steps recorded yet."),
                );
            }
            for group in groups {
                let group_name = group.name.clone();
                let group_key = group_name.to_ascii_lowercase();
                let selector = format!("flow-rail-group-{group_key}");
                let expanded = self.view_state.group_expanded(&run.key, &group_name);
                let toggle_name = group_name.clone();
                let key = run.key.clone();
                let toggle: Rc<RailAction> = Rc::new(move |this, _, cx| {
                    this.view_state.toggle_group(&key, toggle_name.clone());
                    cx.notify();
                });
                let click_toggle = Rc::clone(&toggle);
                let header = div()
                    .id(SharedString::from(selector.clone()))
                    .debug_selector(move || selector.clone())
                    .cursor_pointer()
                    .tab_index(0)
                    .focus_visible(|style| style.bg(theme::raised()))
                    .a11y_toggle(format!("{group_name} group"), expanded)
                    .test_support()
                    .flex()
                    .items_center()
                    .gap(px(7.))
                    .w_full()
                    .min_h(px(theme::scaled(26.)))
                    .pl(px(theme::scaled(16.)))
                    .pr(px(theme::scaled(16.)))
                    .py(px(theme::scaled(4.)))
                    .hover(|style| style.bg(theme::surface()))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        click_toggle(this, window, cx);
                    }))
                    .on_key_down(cx.listener(move |this, event: &KeyDownEvent, window, cx| {
                        if is_activate_key(event) {
                            toggle(this, window, cx);
                            cx.stop_propagation();
                        }
                    }))
                    .child(icon(
                        if expanded {
                            "icons/icon-chevron-down.svg"
                        } else {
                            "icons/icon-chevron-right.svg"
                        },
                        px(theme::icon_tiny()),
                        theme::text_muted(),
                    ))
                    .child(
                        div()
                            .text_size(px(theme::font_micro()))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(theme::text_muted())
                            .child(group_name.to_uppercase()),
                    )
                    .child(div().flex_1())
                    .child(
                        div()
                            .font_family(theme::code_font())
                            .text_size(px(theme::font_micro()))
                            .text_color(theme::text_muted())
                            .child(group.step_ids.len().to_string()),
                    );
                list = list.child(header);
                if expanded {
                    for id in &group.step_ids {
                        if let Some(step) = run.steps.iter().find(|step| &step.id == id) {
                            list =
                                list.child(self.render_rail_row(run, step, selected, window, cx));
                            if step.per_task && !step.lanes.is_empty() {
                                // A per-task step's task lanes are its sub-rows:
                                // open while some task still has work to do,
                                // folded once every task is finished — unless
                                // the person chose otherwise.
                                let lanes_open = self.view_state.step_lanes_open(
                                    &run.key,
                                    &step.id,
                                    lanes_open_by_default(step),
                                );
                                if lanes_open {
                                    let step_selected = selected == Some(step.id.as_str());
                                    for lane in &step.lanes {
                                        list = list.child(self.render_rail_lane_row(
                                            run,
                                            step,
                                            lane,
                                            step_selected,
                                            window,
                                            cx,
                                        ));
                                    }
                                }
                            }
                        }
                    }
                }
            }
            content = content.child(list);
        }
        root = root.child(content);
        root.into_any_element()
    }

    /// The Timeline rail: the derived Timeline, Compact or Raw view, with its
    /// three-way mode toggle on top.
    fn render_timeline(
        &self,
        run: &Run,
        events: &[TimelineEvent],
        mode: TimelineMode,
        selected: Option<&str>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let (current_step, current_task) = run.current_step_and_task();
        let selected_task = selected.and_then(|step| {
            let current = (current_step == step).then_some(current_task).flatten();
            let lanes: Vec<u32> = run
                .steps
                .iter()
                .find(|view| view.id == step && view.per_task)
                .map(|view| view.lanes.iter().map(|lane| lane.number).collect())
                .unwrap_or_default();
            self.view_state
                .resolve_step_task(&run.key, step, lanes, current)
        });
        let mut list = div()
            .id("flow-rail-timeline")
            .debug_selector(|| "flow-rail-timeline".into())
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .py(px(4.))
            .child({
                let mut modes = div()
                    .debug_selector(|| "flow-timeline-modes".into())
                    .flex()
                    .items_center()
                    .gap(px(4.))
                    .w_full()
                    .px(px(theme::scaled(12.)))
                    .py(px(theme::scaled(6.)))
                    .border_b_1()
                    .border_color(theme::border_light());
                for option in TimelineMode::ALL {
                    let key = run.key.clone();
                    let active = option == mode;
                    let selector = format!("flow-timeline-mode-{}", option.key());
                    let select_mode: Rc<RailAction> = Rc::new(move |this, _, cx| {
                        this.view_state.set_timeline_mode(&key, option);
                        cx.notify();
                    });
                    let click_mode = Rc::clone(&select_mode);
                    modes = modes.child(
                        div()
                            .id(SharedString::from(selector.clone()))
                            .debug_selector(move || selector.clone())
                            .a11y_tab(format!("{} timeline", option.label()), active)
                            .test_support()
                            .cursor_pointer()
                            .tab_index(0)
                            .focus_visible(|style| style.bg(theme::raised()))
                            .h(px(theme::scaled(24.)))
                            .px(px(theme::scaled(8.)))
                            .rounded(px(5.))
                            .text_size(px(theme::font_micro()))
                            .font_weight(if active {
                                FontWeight::SEMIBOLD
                            } else {
                                FontWeight::MEDIUM
                            })
                            .text_color(if active {
                                theme::text()
                            } else {
                                theme::text_muted()
                            })
                            .when(active, |chip| chip.bg(theme::raised()))
                            .hover(|style| style.bg(theme::surface()))
                            .on_click(cx.listener(move |this, _, window, cx| {
                                click_mode(this, window, cx);
                            }))
                            .on_key_down(cx.listener(
                                move |this, event: &KeyDownEvent, window, cx| {
                                    if is_activate_key(event) {
                                        select_mode(this, window, cx);
                                        cx.stop_propagation();
                                    }
                                },
                            ))
                            .child(option.label()),
                    );
                }
                modes
            });
        match mode {
            TimelineMode::Timeline => {
                if events.is_empty() {
                    list = list.child(self.timeline_empty(
                        "flow-timeline-empty",
                        "No timeline events yet — run.md has no log rows and no attempt evidence.",
                    ));
                }
                for (index, event) in events.iter().enumerate() {
                    let is_selected = selected == Some(event.step.as_str())
                        && event.task.is_none_or(|task| selected_task == Some(task));
                    list = list.child(self.render_timeline_event(
                        index,
                        event,
                        is_selected,
                        window,
                        cx,
                    ));
                }
            }
            TimelineMode::Compact => {
                let rows = compact(run, events);
                if rows.is_empty() {
                    list = list.child(self.timeline_empty(
                        "flow-timeline-empty",
                        "No steps recorded in the pinned flow or the log.",
                    ));
                }
                for (index, row) in rows.iter().enumerate() {
                    let is_selected = selected == Some(row.step.as_str())
                        && row.task.is_none_or(|task| selected_task == Some(task));
                    list = list.child(self.render_compact_row(index, row, is_selected, window, cx));
                }
            }
            TimelineMode::Raw => {
                for (index, row) in raw_record(run).iter().enumerate() {
                    list = list.child(self.render_raw_row(index, row, selected, window, cx));
                }
            }
        }
        list.into_any_element()
    }

    fn timeline_empty(&self, selector: &'static str, text: &'static str) -> AnyElement {
        div()
            .id(selector)
            .debug_selector(move || selector.into())
            .px(px(theme::scaled(12.)))
            .py(px(theme::scaled(10.)))
            .text_size(px(theme::font_sub()))
            .text_color(theme::text_muted())
            .child(text)
            .into_any_element()
    }

    /// One Timeline event: its clock, state glyph, step and recorded facts. A
    /// click selects the event's real step/task; an event with a record
    /// document also offers Open.
    fn render_timeline_event(
        &self,
        index: usize,
        event: &TimelineEvent,
        is_selected: bool,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let row_selector = format!("flow-timeline-event-{index}");
        let clock_selector = format!("flow-timeline-clock-{index}");
        let detail_selector = format!("flow-timeline-detail-{index}");
        let aria = format!(
            "{} {}{} {}: {}",
            event.clock,
            event.step,
            timeline_task_suffix(event.task),
            event.title,
            event.detail.as_deref().unwrap_or("no recorded detail")
        );
        let color = state_color(event.state);
        let step_id = event.step.clone();
        let task = event.task;
        let clock = event.clock.clone();
        let select_step: Rc<RailAction> = Rc::new(move |this, window, cx| {
            this.select_rail_step(step_id.clone(), task, window, cx);
        });
        let click_step = Rc::clone(&select_step);
        let title_line = format!("{}{}", event.step, timeline_task_suffix(event.task));
        let word = event.word;
        let detail = event.detail.clone();
        let mut row = div()
            .id(SharedString::from(row_selector.clone()))
            .debug_selector(move || row_selector.clone())
            .a11y_option(aria, is_selected)
            .test_support()
            .cursor_pointer()
            .tab_index(0)
            .focus_visible(|style| style.bg(theme::raised()))
            .flex()
            .items_center()
            .gap(px(8.))
            .w_full()
            .min_h(px(theme::scaled(40.)))
            .pl(px(theme::scaled(14.)))
            .pr(px(theme::scaled(10.)))
            .py(px(theme::scaled(5.)))
            .when(is_selected, |row| {
                row.bg(theme::surface())
                    .border_l_2()
                    .border_color(theme::accent())
            })
            .hover(|style| style.bg(theme::surface()))
            .on_click(cx.listener(move |this, _, window, cx| {
                click_step(this, window, cx);
            }))
            .on_key_down(cx.listener(move |this, event: &KeyDownEvent, window, cx| {
                if is_activate_key(event) {
                    select_step(this, window, cx);
                    cx.stop_propagation();
                }
            }));
        row = row.child(
            div()
                .id(SharedString::from(clock_selector.clone()))
                .debug_selector(move || clock_selector.clone())
                .test_support()
                .flex_shrink_0()
                .w(px(theme::scaled(54.)))
                .font_family(theme::code_font())
                .text_size(px(theme::font_micro()))
                .text_color(theme::text_muted())
                .child(clock),
        );
        row = row.child(if event.live {
            div()
                .id(SharedString::from(format!("flow-timeline-spinner-{index}")))
                .debug_selector({
                    let selector = format!("flow-timeline-spinner-{index}");
                    move || selector.clone()
                })
                .test_support()
                .child(motion::spinner(
                    SharedString::from(format!("flow-timeline-spin-{index}")),
                    "icons/icon-spinner.svg",
                    px(theme::icon_small()),
                    color,
                ))
                .into_any_element()
        } else {
            icon(state_icon(event.state), px(theme::icon_small()), color).into_any_element()
        });
        let mut body = div()
            .flex()
            .flex_col()
            .gap(px(1.))
            .flex_1()
            .min_w_0()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(5.))
                    .w_full()
                    .child(
                        div()
                            .truncate()
                            .flex_shrink_0()
                            .text_size(px(theme::font_sub()))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(theme::text())
                            .child(title_line),
                    )
                    .child(
                        div()
                            .flex_shrink_0()
                            .text_size(px(theme::font_micro()))
                            .text_color(theme::text_muted())
                            .child(word),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_size(px(theme::font_micro()))
                            .text_color(if event.live {
                                theme::BEHIND
                            } else {
                                theme::text_dim()
                            })
                            .child(event.title.clone()),
                    ),
            );
        let detail_text = detail.unwrap_or_else(|| "—".to_owned());
        body = body.child(
            div()
                .id(SharedString::from(detail_selector.clone()))
                .debug_selector(move || detail_selector.clone())
                .role(Role::Status)
                .aria_label(detail_text.clone())
                .test_support()
                .truncate()
                .text_size(px(theme::font_micro()))
                .line_height(relative(1.45))
                .text_color(theme::text_muted())
                .child(detail_text),
        );
        row = row.child(body);
        if let Some(artifact) = &event.artifact {
            let open_path = artifact.clone();
            let open_artifact: Rc<RailAction> = Rc::new(move |this, window, cx| {
                this.open_artifact(open_path.clone(), window, cx);
            });
            let click_open = Rc::clone(&open_artifact);
            let name = artifact
                .file_name()
                .map(|name| name.to_string_lossy().into_owned())
                .unwrap_or_else(|| artifact.display().to_string());
            let open_selector = format!("flow-timeline-open-{index}");
            row = row.child(
                div()
                    .id(SharedString::from(open_selector.clone()))
                    .debug_selector(move || open_selector.clone())
                    .a11y_button(format!("Open {name}"))
                    .test_support()
                    .flex_shrink_0()
                    .cursor_pointer()
                    .tab_index(0)
                    .focus_visible(|style| style.bg(theme::raised()))
                    .rounded(px(5.))
                    .px(px(6.))
                    .py(px(2.))
                    .text_size(px(theme::font_micro()))
                    .text_color(theme::accent_ink())
                    .hover(|style| style.text_color(theme::text()))
                    .tooltip(tooltip_text(format!("Open {name} in Documents")))
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(cx.listener(move |this, _, window, cx| {
                        click_open(this, window, cx);
                        cx.stop_propagation();
                    }))
                    .on_key_down(cx.listener(move |this, event: &KeyDownEvent, window, cx| {
                        if is_activate_key(event) {
                            open_artifact(this, window, cx);
                            cx.stop_propagation();
                        }
                    }))
                    .child("Open"),
            );
        }
        row.into_any_element()
    }

    /// One Compact row: a step/task with its recorded attempts, rounds, work
    /// and latest outcome. A click selects that step/task.
    fn render_compact_row(
        &self,
        index: usize,
        row: &CompactRow,
        is_selected: bool,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let selector = format!("flow-timeline-compact-{index}");
        let title = format!("{}{}", row.step, timeline_task_suffix(row.task));
        let mut meta = kind_word(row.kind).to_owned();
        meta.push_str(&format!(" · {}", count_word(row.attempts, "attempt")));
        if let Some(latest) = &row.latest {
            meta.push_str(&format!(" · {latest}"));
        }
        let work = match row.recorded_ms {
            Some(ms) => format!("recorded {}", duration_ms_words(ms)),
            None => "no recorded duration".to_owned(),
        };
        let rounds = (!row.rounds.is_empty()).then(|| format!("rounds {}", row.rounds.join(", ")));
        let detail = match rounds {
            Some(rounds) => format!("{work} · {rounds}"),
            None => work,
        };
        let aria = format!("{title} {}: {detail}", meta);
        let step_id = row.step.clone();
        let task = row.task;
        let color = state_color(row.state);
        let select_step: Rc<RailAction> = Rc::new(move |this, window, cx| {
            this.select_rail_step(step_id.clone(), task, window, cx);
        });
        let click_step = Rc::clone(&select_step);
        div()
            .id(SharedString::from(selector.clone()))
            .debug_selector(move || selector.clone())
            .a11y_option(aria, is_selected)
            .test_support()
            .cursor_pointer()
            .tab_index(0)
            .focus_visible(|style| style.bg(theme::raised()))
            .flex()
            .items_center()
            .gap(px(8.))
            .w_full()
            .min_h(px(theme::scaled(42.)))
            .pl(px(theme::scaled(14.)))
            .pr(px(theme::scaled(10.)))
            .py(px(theme::scaled(5.)))
            .when(is_selected, |row| {
                row.bg(theme::surface())
                    .border_l_2()
                    .border_color(theme::accent())
            })
            .hover(|style| style.bg(theme::surface()))
            .on_click(cx.listener(move |this, _, window, cx| {
                click_step(this, window, cx);
            }))
            .on_key_down(cx.listener(move |this, event: &KeyDownEvent, window, cx| {
                if is_activate_key(event) {
                    select_step(this, window, cx);
                    cx.stop_propagation();
                }
            }))
            .child(icon(state_icon(row.state), px(theme::icon_small()), color))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(1.))
                    .flex_1()
                    .min_w_0()
                    .child(
                        div()
                            .truncate()
                            .text_size(px(theme::font_sub()))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(theme::text())
                            .child(title),
                    )
                    .child(
                        div()
                            .truncate()
                            .text_size(px(theme::font_micro()))
                            .text_color(theme::text_muted())
                            .child(meta),
                    )
                    .child(
                        div()
                            .truncate()
                            .text_size(px(theme::font_micro()))
                            .text_color(theme::text_muted())
                            .child(detail),
                    ),
            )
            .into_any_element()
    }

    /// One Raw record line. A log row is clickable and selects the step it
    /// names; a header line is plain text.
    fn render_raw_row(
        &self,
        index: usize,
        row: &RawRow,
        selected: Option<&str>,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let selector = format!("flow-timeline-raw-{index}");
        let line = row.line.clone();
        if let Some(step) = &row.step {
            let step_id = step.clone();
            let task = row.task;
            let is_selected = selected == Some(step.as_str());
            let select_step: Rc<RailAction> = Rc::new(move |this, window, cx| {
                this.select_rail_step(step_id.clone(), task, window, cx);
            });
            let click_step = Rc::clone(&select_step);
            div()
                .id(SharedString::from(selector.clone()))
                .debug_selector(move || selector.clone())
                .a11y_option(format!("Raw row {line}"), is_selected)
                .test_support()
                .cursor_pointer()
                .tab_index(0)
                .focus_visible(|style| style.bg(theme::raised()))
                .w_full()
                .px(px(theme::scaled(12.)))
                .py(px(theme::scaled(3.)))
                .when(is_selected, |row| row.bg(theme::surface()))
                .hover(|style| style.bg(theme::surface()))
                .font_family(theme::code_font())
                .text_size(px(theme::font_micro()))
                .line_height(relative(1.45))
                .text_color(theme::text_dim())
                .child(line)
                .on_click(cx.listener(move |this, _, window, cx| {
                    click_step(this, window, cx);
                }))
                .on_key_down(cx.listener(move |this, event: &KeyDownEvent, window, cx| {
                    if is_activate_key(event) {
                        select_step(this, window, cx);
                        cx.stop_propagation();
                    }
                }))
                .into_any_element()
        } else {
            div()
                .id(SharedString::from(selector.clone()))
                .debug_selector(move || selector.clone())
                .test_support()
                .w_full()
                .px(px(theme::scaled(12.)))
                .py(px(theme::scaled(3.)))
                .font_family(theme::code_font())
                .text_size(px(theme::font_micro()))
                .line_height(relative(1.45))
                .text_color(theme::text_muted())
                .child(line)
                .into_any_element()
        }
    }

    /// The Workflow header's Template action: the repository's existing
    /// Workflow editor in Repos, with the view being left pushed for Back.
    fn render_rail_template(&self, run: &Run, cx: &mut Context<Self>) -> AnyElement {
        let open_repo = run.key.repo.clone();
        let open_template: Rc<RailAction> = Rc::new(move |this, window, cx| {
            this.open_run_template(open_repo.clone(), window, cx);
        });
        let click_template = Rc::clone(&open_template);
        div()
            .id("flow-rail-template")
            .debug_selector(|| "flow-rail-template".into())
            .a11y_button("Open flow")
            .test_support()
            .cursor_pointer()
            .tab_index(0)
            .focus_visible(|style| style.bg(theme::raised()))
            .flex_shrink_0()
            .flex()
            .items_center()
            .gap(px(5.))
            .h(px(theme::scaled(24.)))
            .px(px(7.))
            .rounded(px(6.))
            .text_size(px(theme::font_meta()))
            .text_color(theme::text_dim())
            .hover(|style| style.bg(theme::raised()))
            .tooltip(tooltip_text("Open this repository's flow editor in Repos."))
            .on_click(cx.listener(move |this, _, window, cx| {
                click_template(this, window, cx);
            }))
            .on_key_down(cx.listener(move |this, event: &KeyDownEvent, window, cx| {
                if is_activate_key(event) {
                    open_template(this, window, cx);
                    cx.stop_propagation();
                }
            }))
            .child(icon(
                "icons/icon-external.svg",
                px(theme::scaled(14.)),
                theme::text_muted(),
            ))
            .child("Open flow")
            .into_any_element()
    }

    /// The read-only Workflow rail: the run's pinned graph drawn by the shared
    /// [`crate::ui::graph`] layout and routing, with the run's real node
    /// states and the selected step marked. A node press selects that step in
    /// the main column; nothing here can change the workflow.
    fn render_rail_graph(
        &self,
        run: &Run,
        selected: Option<&str>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let Some(workflow) = run.graph.as_ref().filter(|graph| !graph.steps.is_empty()) else {
            return div()
                .id("flow-rail-graph-empty")
                .debug_selector(|| "flow-rail-graph-empty".into())
                .flex_1()
                .px(px(12.))
                .py(px(10.))
                .text_size(px(theme::font_sub()))
                .text_color(theme::text_muted())
                .child("No pinned flow to show.")
                .into_any_element();
        };
        let layout = crate::ui::graph::live_layout(workflow);
        let states = |id: &str| {
            run.steps
                .iter()
                .find(|step| step.id == id)
                .map(|step| step.state)
        };
        let diagram = crate::ui::graph::Diagram {
            layout: &layout,
            selected,
            debug_selector: "flow-rail-graph",
            node_selector: &|node| format!("flow-rail-node-{}", node.id),
            mark_selector: &|node| format!("flow-rail-node-selected-{}", node.id),
            node_label: &|node| format!("Step {}", node.id),
            node_state: &states,
        }
        .render(
            |this, id, _window, cx| {
                this.select_run_step(id.to_owned(), cx);
            },
            cx,
        );
        let summary = workflow_summary(run);
        let edges = back_edges(workflow);
        let mut body = div()
            .flex()
            .flex_col()
            .gap(px(theme::scaled(10.)))
            .flex_1()
            .min_h_0()
            .w_full()
            .px(px(theme::scaled(10.)))
            .pt(px(theme::scaled(10.)))
            .pb(px(theme::scaled(14.)));
        body = body.child(
            div()
                .debug_selector(|| "flow-rail-graph-summary".into())
                .flex()
                .flex_wrap()
                .w_full()
                .text_size(px(theme::font_micro()))
                .line_height(relative(1.45))
                .text_color(theme::text_muted())
                .child(if summary.is_empty() {
                    "The run has not started.".to_owned()
                } else {
                    summary.join(" · ")
                }),
        );
        body = body.child(
            div()
                .id("flow-rail-graph-scroll")
                .debug_selector(|| "flow-rail-graph-scroll".into())
                .flex()
                .flex_col()
                .flex_1()
                .w_full()
                .min_w_0()
                .min_h_0()
                .overflow_x_scroll()
                .overflow_y_scroll()
                .child(diagram),
        );
        if !edges.is_empty() {
            body = body.child(
                div()
                    .debug_selector(|| "flow-rail-graph-legend".into())
                    .flex()
                    .items_start()
                    .gap(px(6.))
                    .w_full()
                    .text_size(px(theme::font_micro()))
                    .line_height(relative(1.45))
                    .text_color(theme::text_muted())
                    .child(icon(
                        "icons/icon-refresh.svg",
                        px(theme::icon_tiny()),
                        theme::text_muted(),
                    ))
                    .child(div().flex_1().min_w_0().whitespace_normal().child(format!(
                        "{} — {}",
                        count_word(edges.len(), "back-edge"),
                        edges.join(" · ")
                    ))),
            );
        }
        body.into_any_element()
    }

    fn render_rail_row(
        &self,
        run: &Run,
        step: &StepView,
        selected: Option<&str>,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let outcome = step_outcome(run, step);
        let duration = step_duration(run, step);
        let attention = step_attention(run, step);
        let is_selected = selected == Some(step.id.as_str());
        let color = state_color(step.state);
        let running = step.state == StepState::Running;
        // A running step's row is the spinner's job: the bare state word would
        // say the same thing twice, and a per-task step's lanes are what a
        // person actually needs to read (two tasks of one step can work at
        // once). A gate's "running the gate" or a merge's own sentence still
        // names something the spinner cannot. Reduced motion turns the spinner
        // into a still glyph, so there the word stays.
        // The spinner claims motion, so it runs only while a live driver
        // drives the run — this window's worker or another warp-flow process
        // holding the run lock. A record that still says running with no
        // driver behind it is a takeover and keeps the static glyph and word.
        let spin = running && !motion::reduced() && self.run_active(run);
        let lane_label = spin.then(|| running_lane_label(step)).flatten();

        let row_selector = format!("flow-rail-step-{}", step.id);
        let outcome_selector = format!("flow-rail-outcome-{}", step.id);
        let duration_selector = format!("flow-rail-duration-{}", step.id);
        let attention_selector = format!("flow-rail-attention-{}", step.id);
        let id_for_key = step.id.clone();
        let select_step: Rc<RailAction> = Rc::new(move |this, window, cx| {
            this.select_rail_step(id_for_key.clone(), None, window, cx);
        });
        let click_step = Rc::clone(&select_step);

        let mut detail = div()
            .flex()
            .flex_col()
            .gap(px(1.))
            .flex_1()
            .min_w_0()
            .child(
                div()
                    .truncate()
                    .text_size(px(theme::font_sub()))
                    .font_weight(FontWeight::SEMIBOLD)
                    .line_height(relative(1.3))
                    .text_color(theme::text())
                    .child(step.id.clone()),
            );
        if let Some(lanes) = lane_label.clone() {
            let lanes_selector = format!("flow-rail-lanes-{}", step.id);
            detail = detail.child(
                div()
                    .id(SharedString::from(lanes_selector.clone()))
                    .debug_selector(move || lanes_selector.clone())
                    .role(Role::Status)
                    .aria_label(format!("{}: running {lanes}", step.id))
                    .test_support()
                    .truncate()
                    .text_size(px(theme::font_micro()))
                    .text_color(theme::BEHIND)
                    .child(lanes),
            );
        } else if !spin || outcome != "running" {
            detail = detail.child(
                div()
                    .id(SharedString::from(outcome_selector.clone()))
                    .debug_selector({
                        let selector = outcome_selector.clone();
                        move || selector.clone()
                    })
                    .role(Role::Status)
                    .aria_label(format!("{}: {}", step.id, outcome))
                    .test_support()
                    .truncate()
                    .text_size(px(theme::font_micro()))
                    .text_color(theme::text_muted())
                    .child(outcome.clone()),
            );
        }

        let mut right = div().flex().flex_shrink_0().items_center().gap(px(6.));
        // `running` is the spinner's word; only a paused run still needs the
        // attention text beside it.
        if let Some(word) = attention.filter(|word| *word != "running") {
            let attention_color = match word {
                "running" => theme::BEHIND,
                "waiting" => theme::CHANGES,
                "failed" => theme::DANGER,
                _ => theme::text_dim(),
            };
            right = right.child(
                div()
                    .id(SharedString::from(attention_selector.clone()))
                    .debug_selector(move || attention_selector.clone())
                    .role(Role::Status)
                    .aria_label(format!("{} attention: {}", step.id, word))
                    .test_support()
                    .flex_shrink_0()
                    .text_size(px(theme::font_micro()))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(attention_color)
                    .child(word),
            );
        }
        if let Some(duration) = duration {
            right = right.child(
                div()
                    .id(SharedString::from(duration_selector.clone()))
                    .debug_selector(move || duration_selector.clone())
                    .role(Role::Status)
                    .aria_label(format!("{} duration: {}", step.id, duration))
                    .test_support()
                    .flex_shrink_0()
                    .font_family(theme::code_font())
                    .text_size(px(theme::font_micro()))
                    .text_color(theme::text_muted())
                    .child(duration),
            );
        }

        let has_lanes = step.per_task && !step.lanes.is_empty();
        let lanes_open = has_lanes
            && self
                .view_state
                .step_lanes_open(&run.key, &step.id, lanes_open_by_default(step));
        let mut row = div()
            .id(SharedString::from(row_selector.clone()))
            .debug_selector(move || row_selector.clone())
            .a11y_option(format!("Step {}", step.id), is_selected)
            .test_support()
            .group(RAIL_STEP_GROUP)
            .cursor_pointer()
            .tab_index(0)
            .focus_visible(|style| style.bg(theme::raised()))
            .flex()
            .items_center()
            .gap(px(8.))
            .w_full()
            .min_h(px(theme::scaled(37.)))
            .pl(px(theme::scaled(16.)))
            .pr(px(theme::scaled(12.)))
            .py(px(theme::scaled(4.)))
            .when(is_selected, |row| {
                row.bg(theme::surface())
                    .border_l_2()
                    .border_color(theme::accent())
            })
            .hover(|style| style.bg(theme::surface()))
            .on_click(cx.listener(move |this, _, window, cx| {
                click_step(this, window, cx);
            }));
        if has_lanes {
            let toggle_selector = format!("flow-rail-step-toggle-{}", step.id);
            let toggle_run = run.key.clone();
            let toggle_step = step.id.clone();
            let toggle_lanes: Rc<RailAction> = Rc::new(move |this, _, cx| {
                this.view_state
                    .toggle_step_lanes(&toggle_run, &toggle_step, lanes_open);
                cx.notify();
            });
            let click_lanes = Rc::clone(&toggle_lanes);
            let toggle = div()
                .id(SharedString::from(toggle_selector.clone()))
                .debug_selector(move || toggle_selector.clone())
                .a11y_toggle(format!("{} task rows", step.id), lanes_open)
                .test_support()
                .cursor_pointer()
                .tab_index(0)
                // The disclosure only appears while its step row is hovered
                // (or the control itself has keyboard focus): rows read as
                // plain rows, not a column of chevrons. It sits in the row's
                // left padding so showing it never shifts the state glyph and
                // every step's glyph stays on the same line.
                .absolute()
                .left(px(0.))
                .top(px(theme::scaled(9.)))
                .opacity(0.)
                .group_hover(RAIL_STEP_GROUP, |style| style.opacity(1.))
                .focus_visible(|style| style.bg(theme::raised()).opacity(1.))
                .flex()
                .flex_shrink_0()
                .items_center()
                .justify_center()
                .w(px(theme::scaled(16.)))
                .h(px(theme::scaled(20.)))
                .rounded(px(4.))
                .hover(|style| style.bg(theme::raised()))
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(cx.listener(move |this, _, window, cx| {
                    click_lanes(this, window, cx);
                    cx.stop_propagation();
                }))
                .on_key_down(cx.listener(move |this, event: &KeyDownEvent, window, cx| {
                    if is_activate_key(event) {
                        toggle_lanes(this, window, cx);
                        cx.stop_propagation();
                    }
                }))
                .child(icon(
                    if lanes_open {
                        "icons/icon-chevron-down.svg"
                    } else {
                        "icons/icon-chevron-right.svg"
                    },
                    px(theme::icon_tiny()),
                    theme::text_muted(),
                ));
            row = row.child(toggle);
        }
        row = row
            .on_key_down(cx.listener(move |this, event: &KeyDownEvent, window, cx| {
                if is_activate_key(event) {
                    select_step(this, window, cx);
                    cx.stop_propagation();
                }
            }))
            .child(if spin {
                // The state glyph is the spinner: motion is what says the
                // step is working, so the row never repeats the word beside
                // it. The wrapper carries the selector a probe reads.
                div()
                    .id(SharedString::from(format!("flow-rail-spinner-{}", step.id)))
                    .debug_selector({
                        let selector = format!("flow-rail-spinner-{}", step.id);
                        move || selector.clone()
                    })
                    .test_support()
                    .child(motion::spinner(
                        SharedString::from(format!("flow-rail-spin-{}", step.id)),
                        "icons/icon-spinner.svg",
                        px(theme::icon_small()),
                        color,
                    ))
                    .into_any_element()
            } else {
                icon(state_icon(step.state), px(theme::icon_small()), color).into_any_element()
            })
            .child(detail)
            .child(right);
        row.into_any_element()
    }

    /// One task lane under a per-task step: the task's own state, number and
    /// title. A click selects the step and this task in the Run tab's record.
    fn render_rail_lane_row(
        &self,
        run: &Run,
        step: &StepView,
        lane: &LaneView,
        step_selected: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let lane_selector = format!("flow-rail-lane-{}-{:02}", step.id, lane.number);
        let word = super::run_record::task_tab_word(lane.state);
        let (current_step, current_task) = run.current_step_and_task();
        let current = (current_step == step.id).then_some(current_task).flatten();
        let resolved = self.view_state.resolve_step_task(
            &run.key,
            &step.id,
            step.lanes.iter().map(|lane| lane.number),
            current,
        );
        let is_selected = step_selected && resolved == Some(lane.number);
        let color = state_color(lane.state);
        let number = lane.number;
        let title = lane.title.clone();
        let step_id = step.id.clone();
        let _ = window;
        let select_lane: Rc<RailAction> = Rc::new(move |this, window, cx| {
            this.select_rail_step(step_id.clone(), Some(number), window, cx);
        });
        let click_lane = Rc::clone(&select_lane);
        div()
            .id(SharedString::from(lane_selector.clone()))
            .debug_selector(move || lane_selector.clone())
            .a11y_button(format!("Task {number:02}: {title}, {word}"))
            .test_support()
            .cursor_pointer()
            .tab_index(0)
            .focus_visible(|style| style.bg(theme::raised()))
            .flex()
            .items_center()
            .gap(px(7.))
            .w_full()
            .min_h(px(theme::scaled(30.)))
            .pl(px(theme::scaled(38.)))
            .pr(px(theme::scaled(12.)))
            .py(px(theme::scaled(2.)))
            .border_l_2()
            .border_color(if is_selected {
                theme::accent()
            } else {
                theme::hairline()
            })
            .when(is_selected, |row| row.bg(theme::surface()))
            .hover(|style| style.bg(theme::surface()))
            .on_click(cx.listener(move |this, _, window, cx| {
                click_lane(this, window, cx);
            }))
            .on_key_down(cx.listener(move |this, event: &KeyDownEvent, window, cx| {
                if is_activate_key(event) {
                    select_lane(this, window, cx);
                    cx.stop_propagation();
                }
            }))
            .child(icon(state_icon(lane.state), px(theme::icon_tiny()), color))
            .child(
                div()
                    .flex_shrink_0()
                    .font_family(theme::code_font())
                    .text_size(px(theme::font_micro()))
                    .text_color(theme::text_muted())
                    .child(format!("{number:02}")),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_size(px(theme::font_micro()))
                    .text_color(if is_selected {
                        theme::text()
                    } else {
                        theme::text_dim()
                    })
                    .child(title),
            )
            .child(
                div()
                    .flex_shrink_0()
                    .text_size(px(theme::font_micro()))
                    .text_color(color)
                    .child(word),
            )
            .into_any_element()
    }

    fn render_mini_rail(
        &self,
        run: &Run,
        selected: Option<&str>,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let root = div()
            .id("flow-rail-mini")
            .debug_selector(|| "flow-rail-mini".into())
            .flex()
            .flex_col()
            .items_center()
            .gap(px(6.))
            .flex_shrink_0()
            .w(px(theme::scaled(MINI_RAIL_WIDTH)))
            .h_full()
            .min_h_0()
            .bg(theme::window_chrome())
            .border_l_1()
            .border_color(theme::hairline())
            .py(px(8.))
            .child(
                div()
                    .id("flow-rail-expand")
                    .debug_selector(|| "flow-rail-expand".into())
                    .cursor_pointer()
                    .tab_index(0)
                    .focus_visible(|style| style.bg(theme::raised()))
                    .a11y_button("Restore the Steps rail")
                    .test_support()
                    .flex()
                    .items_center()
                    .justify_center()
                    .size(px(theme::scaled(24.)))
                    .rounded(px(4.))
                    .hover(|style| style.bg(theme::raised()))
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.view_state.set_rail_collapsed(false);
                        cx.notify();
                    }))
                    .on_key_down(cx.listener(|this, event: &KeyDownEvent, _, cx| {
                        if is_activate_key(event) {
                            this.view_state.set_rail_collapsed(false);
                            cx.notify();
                            cx.stop_propagation();
                        }
                    }))
                    .child(icon(
                        "icons/icon-panel-left-on.svg",
                        px(theme::scaled(16.)),
                        theme::text_muted(),
                    )),
            );
        let mut list = div()
            .id("flow-rail-mini-list")
            .debug_selector(|| "flow-rail-mini-list".into())
            .flex()
            .flex_col()
            .items_center()
            .gap(px(2.))
            .w_full()
            .min_h_0()
            .overflow_y_scroll();
        for (index, group) in groups(run).into_iter().enumerate() {
            if index > 0 {
                list = list.child(
                    div()
                        .w(px(theme::scaled(32.)))
                        .h(px(1.))
                        .my(px(2.))
                        .bg(theme::border_light()),
                );
            }
            let mut group_div = div().flex().flex_col().items_center().gap(px(2.));
            for id in &group.step_ids {
                let Some(step) = run.steps.iter().find(|step| &step.id == id) else {
                    continue;
                };
                let selector = format!("flow-rail-mini-step-{}", step.id);
                let is_selected = selected == Some(step.id.as_str());
                let color = state_color(step.state);
                let id_for_key = step.id.clone();
                let select_step: Rc<RailAction> = Rc::new(move |this, window, cx| {
                    this.select_rail_step(id_for_key.clone(), None, window, cx);
                });
                let click_step = Rc::clone(&select_step);
                group_div = group_div.child(
                    div()
                        .id(SharedString::from(selector.clone()))
                        .debug_selector(move || selector.clone())
                        .role(Role::Status)
                        .aria_label(format!("Step {}", step.id))
                        .test_support()
                        .cursor_pointer()
                        .tab_index(0)
                        .focus_visible(|style| style.bg(theme::raised()))
                        .flex()
                        .items_center()
                        .justify_center()
                        .w(px(theme::scaled(32.)))
                        .h(px(theme::scaled(30.)))
                        .rounded(px(4.))
                        .when(is_selected, |item| {
                            item.bg(theme::raised())
                                .border_l_2()
                                .border_color(theme::accent())
                        })
                        .hover(|style| style.bg(theme::surface()))
                        .on_click(cx.listener(move |this, _, window, cx| {
                            click_step(this, window, cx);
                        }))
                        .on_key_down(cx.listener(move |this, event: &KeyDownEvent, window, cx| {
                            if is_activate_key(event) {
                                select_step(this, window, cx);
                                cx.stop_propagation();
                            }
                        }))
                        .child(
                            if step.state == StepState::Running
                                && !motion::reduced()
                                && self.run_active(run)
                            {
                                motion::spinner(
                                    SharedString::from(format!(
                                        "flow-rail-mini-spinner-{}",
                                        step.id
                                    )),
                                    "icons/icon-spinner.svg",
                                    px(theme::icon_small()),
                                    color,
                                )
                            } else {
                                icon(state_icon(step.state), px(theme::icon_small()), color)
                                    .into_any_element()
                            },
                        ),
                );
            }
            list = list.child(group_div);
        }
        root.child(list).into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::{Column, RunKey, RunRow, RunState, StepEvidence, StepView};
    use std::path::PathBuf;
    use warp_flow_core::graph::Workflow;

    fn workflow(text: &str) -> Workflow {
        Workflow::parse(text).expect("the graph parses")
    }

    fn step_view(id: &str, state: StepState, kind: StepKind, per_task: bool) -> StepView {
        StepView {
            id: id.to_owned(),
            kind: Some(kind),
            detail: String::new(),
            per_task,
            state,
            note: None,
            lanes: Vec::new(),
        }
    }

    fn run_with(workflow: Option<Workflow>, steps: Vec<StepView>) -> Run {
        Run {
            key: RunKey {
                repo: PathBuf::from("/tmp/repo"),
                id: "demo".to_owned(),
            },
            dir: PathBuf::from("/tmp/repo/.scratch/demo"),
            has_run: true,
            title: "Demo".to_owned(),
            status: RunState::Running,
            column: Column::Running,
            held_result: false,
            waiting_for_door: false,
            step: "code@01".to_owned(),
            workflow: "implement@7".to_owned(),
            attempts: 0,
            attempt_budget: None,
            tasks_total: 0,
            tasks_done: 0,
            task_rows: Vec::new(),
            task_levels: Vec::new(),
            question: None,
            open_questions: Vec::new(),
            rows: Vec::new(),
            stop_reason: None,
            graph: workflow,
            workflow_path: None,
            workflow_note: None,
            steps,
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

    fn row(step: &str, task: &str, outcome: &str, at: &str) -> RunRow {
        RunRow {
            step: step.to_owned(),
            task: task.to_owned(),
            attempt: "1".to_owned(),
            outcome: outcome.to_owned(),
            at: at.to_owned(),
        }
    }

    #[test]
    fn the_shipped_template_derives_the_five_phases_from_the_graph() {
        let template = workflow(include_str!("../../.flow/workflow.toml"));
        let phases = derive_phases(&template).expect("the template fits the phases");
        for id in ["analyze", "approve-plan"] {
            assert_eq!(phases.get(id), Some(&Phase::Plan), "{id} plans");
        }
        assert_eq!(phases.get("code"), Some(&Phase::Build));
        for id in ["version", "fmt", "clippy", "test", "review", "bump"] {
            assert_eq!(phases.get(id), Some(&Phase::Verify), "{id} verifies");
        }
        for id in ["merge", "resolve-conflict", "fix-gates"] {
            assert_eq!(phases.get(id), Some(&Phase::Merge), "{id} merges");
        }
        for id in ["summary", "approve-result", "cleanup"] {
            assert_eq!(phases.get(id), Some(&Phase::Close), "{id} closes");
        }
        assert_eq!(phases.len(), template.steps.len());
    }

    #[test]
    fn a_custom_harness_chain_falls_back_to_one_steps_group() {
        let custom = workflow(
            "schema = 3\nname = \"custom\"\nrevision = 1\n\n\
             [[step]]\nid = \"alpha\"\nkind = \"harness\"\nskill = \"code\"\n\n\
             [[step]]\nid = \"beta\"\nkind = \"harness\"\nskill = \"code\"\ndepends_on = [\"alpha\"]\n",
        );
        assert!(
            derive_phases(&custom).is_none(),
            "a harness-only chain fits no phase model"
        );
        let run = run_with(
            Some(custom),
            vec![
                step_view("alpha", StepState::Done, StepKind::Harness, false),
                step_view("beta", StepState::Running, StepKind::Harness, false),
            ],
        );
        assert_eq!(
            groups(&run),
            vec![RailGroup {
                name: "Steps".to_owned(),
                step_ids: vec!["alpha".to_owned(), "beta".to_owned()],
            }]
        );
    }

    #[test]
    fn every_step_appears_once_in_the_derived_groups() {
        let template = workflow(include_str!("../../.flow/workflow.toml"));
        let steps: Vec<StepView> = template
            .steps
            .iter()
            .map(|step| step_view(&step.id, StepState::Idle, step.kind, step.per_task))
            .collect();
        let run = run_with(Some(template), steps);
        let derived = groups(&run);
        let names: Vec<&str> = derived.iter().map(|group| group.name.as_str()).collect();
        assert_eq!(names, ["Plan", "Build", "Verify", "Merge", "Close"]);
        let mut seen: Vec<&str> = derived
            .iter()
            .flat_map(|group| group.step_ids.iter().map(String::as_str))
            .collect();
        let total = seen.len();
        seen.sort_unstable();
        seen.dedup();
        assert_eq!(seen.len(), total, "no step is listed twice");
        assert_eq!(total, run.steps.len(), "every step is listed once");
    }

    #[test]
    fn a_step_duration_comes_from_recorded_evidence() {
        let graph = workflow(
            "schema = 3\nname = \"implement\"\nrevision = 7\n\n\
             [[step]]\nid = \"code\"\nkind = \"harness\"\nskill = \"code\"\nper_task = true\n",
        );
        let step = step_view("code", StepState::Running, StepKind::Harness, true);
        let mut run = run_with(Some(graph), vec![step]);
        run.rows = vec![
            row("code", "01", "running", "2026-11-21T12:00:00Z"),
            row("code", "01", "running", "2026-11-21T12:05:00Z"),
        ];
        let step = &run.steps[0];
        assert_eq!(
            step_duration(&run, step),
            None,
            "log timestamps alone are not a recorded duration"
        );

        run.evidence = vec![
            StepEvidence {
                step: "code".to_owned(),
                task: Some(1),
                kind: "harness".to_owned(),
                duration_ms: 120_000,
                ..StepEvidence::default()
            },
            StepEvidence {
                step: "code".to_owned(),
                task: Some(2),
                kind: "harness".to_owned(),
                duration_ms: 300_000,
                ..StepEvidence::default()
            },
        ];
        assert_eq!(
            step_duration(&run, step).as_deref(),
            Some("5m 00s"),
            "the longest task attempt's recorded duration"
        );
    }

    #[test]
    fn the_next_step_uses_the_pinned_dependencies() {
        let graph = workflow(
            "schema = 3\nname = \"implement\"\nrevision = 7\n\n\
             [[step]]\nid = \"analyze\"\nkind = \"harness\"\nskill = \"analyze\"\n\n\
             [[step]]\nid = \"code\"\nkind = \"harness\"\nskill = \"code\"\nper_task = true\n\n\
             [[step]]\nid = \"test\"\nkind = \"gate\"\ncommand = \"cargo test\"\nper_task = true\n\
             depends_on = [\"code\"]\n",
        );
        let run = run_with(
            Some(graph),
            vec![
                step_view("analyze", StepState::Done, StepKind::Harness, false),
                step_view("code", StepState::Running, StepKind::Harness, true),
                step_view("test", StepState::Idle, StepKind::Gate, true),
            ],
        );
        assert_eq!(
            next_step(&run).map(|step| step.id.as_str()),
            Some("test"),
            "the running step satisfies the test gate's dependency"
        );

        let mut no_graph = run;
        no_graph.graph = None;
        assert!(
            next_step(&no_graph).is_none(),
            "without the pinned graph there is no graph-derived next"
        );
    }

    #[test]
    fn attention_names_the_running_waiting_failed_and_paused_steps() {
        let mut run = run_with(
            Some(workflow(
                "schema = 3\nname = \"implement\"\nrevision = 7\n\n\
                 [[step]]\nid = \"code\"\nkind = \"harness\"\nskill = \"code\"\nper_task = true\n",
            )),
            vec![step_view(
                "code",
                StepState::Running,
                StepKind::Harness,
                true,
            )],
        );
        assert_eq!(step_attention(&run, &run.steps[0]), Some("running"));
        run.status = RunState::Paused;
        assert_eq!(
            step_attention(&run, &run.steps[0]),
            Some("paused"),
            "a paused run's current step reads paused, not running"
        );
        run.status = RunState::Running;
        run.steps[0].state = StepState::Waiting;
        assert_eq!(step_attention(&run, &run.steps[0]), Some("waiting"));
        run.steps[0].state = StepState::Failed;
        assert_eq!(step_attention(&run, &run.steps[0]), Some("failed"));
        run.steps[0].state = StepState::Skipped;
        assert_eq!(step_attention(&run, &run.steps[0]), None);
    }

    fn timeline_fixture() -> Run {
        let graph = workflow(
            "schema = 3\nname = \"implement\"\nrevision = 7\n\n\
             [[step]]\nid = \"analyze\"\nkind = \"harness\"\nskill = \"analyze\"\nproduces = \"spec.md\"\n\n\
             [[step]]\nid = \"approve-plan\"\nkind = \"question\"\ndepends_on = [\"analyze\"]\n\n\
             [[step]]\nid = \"code\"\nkind = \"harness\"\nskill = \"code\"\nper_task = true\ndepends_on = [\"approve-plan\"]\n\n\
             [[step]]\nid = \"test\"\nkind = \"gate\"\ncommand = \"cargo test\"\nper_task = true\ndepends_on = [\"code\"]\n\n\
             [[step]]\nid = \"merge\"\nkind = \"merge\"\ndepends_on = [\"test\"]\n\n\
             [[step]]\nid = \"cleanup\"\nkind = \"cleanup\"\ndepends_on = [\"merge\"]\n",
        );
        let mut run = run_with(
            Some(graph.clone()),
            vec![
                step_view("analyze", StepState::Done, StepKind::Harness, false),
                step_view("approve-plan", StepState::Done, StepKind::Question, false),
                step_view("code", StepState::Done, StepKind::Harness, true),
                step_view("test", StepState::Failed, StepKind::Gate, true),
                step_view("merge", StepState::Done, StepKind::Merge, false),
                step_view("cleanup", StepState::Done, StepKind::Cleanup, false),
            ],
        );
        run.status = RunState::Blocked;
        run.step = "test@01".to_owned();
        run.rows = vec![
            row("analyze", "-", "done", "2026-11-21T11:00:00Z"),
            row("approve-plan", "-", "waiting", "2026-11-21T11:01:00Z"),
            row("approve-plan", "-", "done", "2026-11-21T11:02:00Z"),
            row("code", "01", "done", "2026-11-21T11:03:00Z"),
            row("test", "01", "passed", "2026-11-21T11:04:00Z"),
            row(
                "test",
                "01",
                "sent-back:code:gate_passed",
                "2026-11-21T11:05:00Z",
            ),
            row("code", "01", "done", "2026-11-21T11:06:00Z"),
            row("test", "01", "failed", "2026-11-21T11:08:00Z"),
            row("merge", "01", "done", "2026-11-21T11:10:00Z"),
            row("cleanup", "-", "done", "2026-11-21T11:12:00Z"),
        ];
        // The edge row's attempt cell is the durable round: the second code
        // attempt and the second test attempt land on 2.
        run.rows[6].attempt = "2".to_owned();
        run.rows[7].attempt = "2".to_owned();
        run.evidence = vec![
            StepEvidence {
                step: "analyze".to_owned(),
                task: None,
                kind: "harness".to_owned(),
                attempt: 1,
                round: Some(1),
                outcome: "done".to_owned(),
                started: "2026-11-21T11:00:00Z".to_owned(),
                finished: "2026-11-21T11:02:00Z".to_owned(),
                duration_ms: 120_000,
                session: Some("ses_a".to_owned()),
                ..StepEvidence::default()
            },
            StepEvidence {
                step: "approve-plan".to_owned(),
                task: None,
                kind: "question".to_owned(),
                attempt: 1,
                round: Some(1),
                outcome: "done".to_owned(),
                waited_ms: Some(30_000),
                ..StepEvidence::default()
            },
            StepEvidence {
                step: "code".to_owned(),
                task: Some(1),
                kind: "harness".to_owned(),
                attempt: 2,
                round: Some(2),
                outcome: "done".to_owned(),
                duration_ms: 60_000,
                session: Some("ses_code".to_owned()),
                ..StepEvidence::default()
            },
            StepEvidence {
                step: "test".to_owned(),
                task: Some(1),
                kind: "gate".to_owned(),
                attempt: 1,
                round: Some(1),
                outcome: "passed".to_owned(),
                duration_ms: 5_000,
                exit_code: Some(0),
                ..StepEvidence::default()
            },
            StepEvidence {
                step: "test".to_owned(),
                task: Some(1),
                kind: "gate".to_owned(),
                attempt: 2,
                round: Some(2),
                outcome: "failed".to_owned(),
                duration_ms: 10_000,
                exit_code: Some(1),
                output: Some("assertion failed".to_owned()),
                ..StepEvidence::default()
            },
            StepEvidence {
                step: "merge".to_owned(),
                task: Some(1),
                kind: "merge".to_owned(),
                attempt: 1,
                round: Some(1),
                outcome: "done".to_owned(),
                duration_ms: 2_000,
                commit: Some("abc123def4567890".to_owned()),
                ..StepEvidence::default()
            },
        ];
        run.repairs = vec![Repair {
            step: "test".to_owned(),
            task: Some("01".to_owned()),
            attempt: "2".to_owned(),
            of: "3".to_owned(),
            outcome: "failed".to_owned(),
            at: "2026-11-21T11:08:00Z".to_owned(),
            summary: "cargo test failed on task 01".to_owned(),
            path: PathBuf::from("/tmp/repo/.scratch/demo/repairs/01.md"),
        }];
        run.sessions = vec![Session {
            session: "ses_a".to_owned(),
            harness: "opencode".to_owned(),
            step: "analyze".to_owned(),
            task: None,
            attempt: "1".to_owned(),
            status: "done".to_owned(),
            updated: "2026-11-21T11:02:00Z".to_owned(),
            text: "analyzed".to_owned(),
            path: PathBuf::from("/tmp/repo/.scratch/demo/sessions/analyze.md"),
        }];
        run
    }

    #[test]
    fn the_timeline_derives_rows_evidence_edges_repairs_and_merges_in_order() {
        let run = timeline_fixture();
        let events = timeline(&run, false, SystemTime::UNIX_EPOCH);
        assert_eq!(events.len(), 10, "one event per row: {events:#?}");
        for pair in events.windows(2) {
            assert!(pair[0].at <= pair[1].at, "chronological: {pair:?}");
        }
        assert_eq!(events[0].step, "analyze");
        assert_eq!(events[0].title, "step done");
        let first = events[0].detail.as_deref().unwrap_or_default();
        assert!(first.contains("duration 2m 00s"), "{first}");
        assert!(first.contains("session ses_a"), "{first}");
        assert_eq!(events[0].artifact, run.sessions[0].path.clone().into());
        assert_eq!(events[0].clock.len(), 8, "HH:MM:SS: {}", events[0].clock);

        // A question's waiting row is its own event, and its answer carries the
        // wait the evidence recorded.
        assert_eq!(events[1].word, "question");
        assert_eq!(events[1].title, "waiting for your answer");
        assert_eq!(events[1].detail, None, "the waiting row borrows nothing");
        assert_eq!(events[2].title, "answered");
        assert!(
            events[2]
                .detail
                .as_deref()
                .is_some_and(|detail| detail.contains("waited 30s")),
            "{:?}",
            events[2].detail
        );

        // The earlier code attempt has no archived evidence in `steps/`; its
        // duration is absent rather than borrowed from the later attempt.
        assert_eq!(events[3].step, "code");
        assert_eq!(
            events[3].detail, None,
            "no invented duration: {:?}",
            events[3].detail
        );

        // The edge row names its target and trigger.
        assert_eq!(events[5].word, "edge");
        assert_eq!(events[5].title, "sent back to code (gate_passed)");

        // The failed gate carries exit code, duration and the repair's reason.
        let failed = &events[7];
        assert_eq!(failed.step, "test");
        assert_eq!(failed.state, StepState::Failed);
        assert_eq!(failed.title, "gate failed");
        let detail = failed.detail.as_deref().unwrap_or_default();
        assert!(detail.contains("duration 10s"), "{detail}");
        assert!(detail.contains("exit 1"), "{detail}");
        assert!(detail.contains("cargo test failed on task 01"), "{detail}");
        assert_eq!(failed.artifact, Some(run.repairs[0].path.clone()));

        // The merge names the landed commit; cleanup names what it did.
        assert_eq!(events[8].title, "merged");
        assert!(
            events[8]
                .detail
                .as_deref()
                .is_some_and(|detail| detail.contains("commit abc123def456")),
            "{:?}",
            events[8].detail
        );
        assert_eq!(events[9].title, "cleaned up");
    }

    #[test]
    fn the_timeline_works_for_done_blocked_paused_and_held_runs_without_inventing_data() {
        for (status, held) in [
            (RunState::Done, false),
            (RunState::Blocked, false),
            (RunState::Paused, false),
            (RunState::Blocked, true),
        ] {
            let mut run = timeline_fixture();
            run.status = status;
            run.held_result = held;
            let events = timeline(&run, false, SystemTime::UNIX_EPOCH);
            assert_eq!(
                events.len(),
                10,
                "the record's rows derive in {status:?} (held {held})"
            );
            assert!(events.iter().all(|event| !event.live));
        }

        // An old record with no evidence keeps its rows and shows missing time
        // or duration as absent/`—`, never a made-up span.
        let mut old = bare_run();
        old.status = RunState::Done;
        old.rows = vec![
            row("code", "01", "done", "2026-11-21T11:00:00Z"),
            row("test", "-", "passed", "not a stamp"),
        ];
        let events = timeline(&old, false, SystemTime::UNIX_EPOCH);
        assert_eq!(events.len(), 2);
        assert_eq!(events[0].detail, None);
        assert_eq!(events[0].artifact, None);
        assert_eq!(events[1].clock, "—", "an unreadable stamp is a dash");
        assert_eq!(events[1].state, StepState::Done);
    }

    #[test]
    fn compact_groups_by_step_and_attempts_and_raw_replays_the_log_table() {
        let run = timeline_fixture();
        let events = timeline(&run, false, SystemTime::UNIX_EPOCH);
        let rows = compact(&run, &events);
        let test = rows
            .iter()
            .find(|row| row.step == "test" && row.task == Some(1))
            .expect("the test task's compact row");
        assert_eq!(test.attempts, 2);
        assert_eq!(test.rounds, vec!["1".to_owned(), "2".to_owned()]);
        assert_eq!(test.latest.as_deref(), Some("failed"));
        assert_eq!(
            test.recorded_ms,
            Some(15_000),
            "the recorded durations of both evidence attempts"
        );
        assert_eq!(test.state, StepState::Failed);
        let analysis = rows
            .iter()
            .find(|row| row.step == "analyze")
            .expect("analyze's row");
        assert_eq!(analysis.attempts, 1);
        assert_eq!(analysis.recorded_ms, Some(120_000));

        let raw = raw_record(&run);
        assert!(raw[0].line.starts_with("status: "), "{:?}", raw[0].line);
        assert!(
            raw.iter()
                .any(|row| row.line == "| test | 01 | 2 | failed | 2026-11-21T11:08:00Z |"),
            "{:?}",
            raw.iter().map(|row| &row.line).collect::<Vec<_>>()
        );
        let failed_row = raw
            .iter()
            .find(|row| row.line.starts_with("| test | 01 | 2 | failed"))
            .expect("raw failed row");
        assert_eq!(failed_row.step.as_deref(), Some("test"));
        assert_eq!(failed_row.task, Some(1));
    }

    #[test]
    fn a_running_attempt_is_live_only_with_a_driver_and_names_the_session_and_state() {
        let mut run = timeline_fixture();
        run.status = RunState::Running;
        run.step = "test@01".to_owned();
        run.evidence.push(StepEvidence {
            step: "code".to_owned(),
            task: Some(2),
            kind: "harness".to_owned(),
            attempt: 1,
            round: Some(1),
            outcome: "running".to_owned(),
            started: "2026-11-21T11:20:00Z".to_owned(),
            finished: String::new(),
            session: Some("ses_live".to_owned()),
            progress_status: Some("busy".to_owned()),
            progress_at: Some("2026-11-21T11:21:00Z".to_owned()),
            ..StepEvidence::default()
        });
        let now = parse_stamp("2026-11-21T11:24:00Z").expect("stamp");
        let live_events = timeline(&run, true, now);
        let running = live_events
            .iter()
            .find(|event| event.step == "code" && event.task == Some(2))
            .expect("the running event");
        assert!(running.live, "a driven running attempt is live");
        assert_eq!(running.state, StepState::Running);
        let detail = running.detail.as_deref().unwrap_or_default();
        assert!(detail.contains("Started "), "{detail}");
        assert!(detail.contains("elapsed 4m 00s"), "{detail}");
        assert!(detail.contains("session ses_live"), "{detail}");
        assert!(detail.contains("busy"), "{detail}");

        // Without a driver the same record shows history, not live motion.
        let stale_events = timeline(&run, false, now);
        let stale = stale_events
            .iter()
            .find(|event| event.step == "code" && event.task == Some(2))
            .expect("the stale running event");
        assert!(!stale.live);
        let detail = stale.detail.as_deref().unwrap_or_default();
        assert!(detail.starts_with("Last known state:"), "{detail}");
        assert!(detail.contains("no live worker drives it"), "{detail}");
        assert!(!detail.contains("elapsed"), "{detail}");
    }

    #[test]
    fn outcomes_read_skipped_not_run_waits_and_real_log_words() {
        let graph = workflow(
            "schema = 3\nname = \"implement\"\nrevision = 7\n\n\
             [[step]]\nid = \"code\"\nkind = \"harness\"\nskill = \"code\"\nper_task = true\n\n\
             [[step]]\nid = \"test\"\nkind = \"gate\"\ncommand = \"cargo test\"\nper_task = true\n\
             depends_on = [\"code\"]\n\n\
             [[step]]\nid = \"off\"\nkind = \"gate\"\nenabled = false\ncommand = \"true\"\n\
             depends_on = [\"test\"]\n",
        );
        let mut run = run_with(
            Some(graph),
            vec![
                step_view("code", StepState::Running, StepKind::Harness, true),
                step_view("test", StepState::Idle, StepKind::Gate, true),
                step_view("off", StepState::Skipped, StepKind::Gate, false),
            ],
        );
        run.rows = vec![row("code", "01", "running", "2026-11-21T12:00:00Z")];
        assert_eq!(step_outcome(&run, &run.steps[0]), "running");
        assert_eq!(step_outcome(&run, &run.steps[1]), "waits for code");
        assert_eq!(step_outcome(&run, &run.steps[2]), "skipped");
        run.steps[1].state = StepState::Idle;
        run.steps[0].state = StepState::Done;
        assert_eq!(step_outcome(&run, &run.steps[1]), "not run yet");
    }
}
