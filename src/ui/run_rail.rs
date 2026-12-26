//! The Run tab's Steps rail: the run's pinned workflow as grouped step rows.
//!
//! Groups derive from the pinned graph's kinds, dependencies and merge
//! references, never from step ids: a graph that does not fit at least two
//! phases falls back to one `Steps` group. Every step appears once, in the
//! workflow's own order. Rows show the real outcome, attention and a duration
//! only when step evidence recorded one; nothing here is persisted.

use std::collections::{BTreeMap, BTreeSet};

use gpui::prelude::*;
use gpui::{
    AnyElement, Context, FontWeight, MouseButton, Role, SharedString, Window, div, px, relative,
};
use gpui_kit::TestSupportExt as _;
use warp_flow_core::graph::{Step, StepKind, Workflow};
use warpui_kit_core::tooltip::tooltip_text;
use warpui_kit_core::{A11y as _, icon, motion};

use crate::store::{LaneView, Run, RunState, StepState, StepView, outcome_state};
use crate::theme;
use crate::ui::view_state::RailView;
use crate::ui::window::FlowApp;

use super::{count_word, duration_ms_words, state_color, state_icon};

/// The width the collapsed rail keeps: enough for one glyph and its progress.
pub(crate) const MINI_RAIL_WIDTH: f32 = 56.;

/// The hover group one step row forms for its task-lane disclosure: the
/// chevron is drawn only while the row is hovered (or focused).
const RAIL_STEP_GROUP: &str = "rail-step";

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
    for step in &run.steps {
        match step.state {
            StepState::Done => done += 1,
            StepState::Running => running += 1,
            StepState::Waiting => waiting += 1,
            StepState::Failed => failed += 1,
            StepState::Skipped => skipped += 1,
            StepState::Idle => not_run += 1,
        }
    }
    let mut parts = Vec::new();
    for (count, label) in [
        (done, "done"),
        (running, "running"),
        (waiting, "waiting"),
        (failed, "failed"),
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
    on_click: impl Fn(&gpui::ClickEvent, &mut gpui::Window, &mut gpui::App) + 'static,
) -> AnyElement {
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
        .on_click(on_click)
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
            cx.listener(|this, _, _, cx| {
                this.view_state.set_rail_collapsed(true);
                cx.notify();
            }),
        );

        if view == RailView::Steps {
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
            let graph_key = key;
            let graph = rail_icon_button(
                "flow-rail-mode-workflow",
                "icons/icon-chart.svg",
                "Show workflow",
                cx.listener(move |this, _, _, cx| {
                    this.view_state
                        .set_rail_view(&graph_key, RailView::Workflow);
                    cx.notify();
                }),
            );
            header = header
                .child(
                    div()
                        .debug_selector(|| "flow-rail-mode".into())
                        .flex()
                        .items_center()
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
        } else {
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
                        .child("Workflow"),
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
            let steps_key = key;
            let steps = rail_icon_button(
                "flow-rail-mode-steps",
                "icons/icon-list.svg",
                "Back to steps",
                cx.listener(move |this, _, _, cx| {
                    this.view_state.set_rail_view(&steps_key, RailView::Steps);
                    cx.notify();
                }),
            );
            header = header
                .child(
                    div()
                        .debug_selector(|| "flow-rail-mode".into())
                        .flex()
                        .items_center()
                        .child(steps),
                )
                .child(collapse);
            content = content.child(header);
        }

        if view == RailView::Workflow {
            content = content.child(self.render_rail_graph(run, selected, cx));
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
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.view_state.toggle_group(&key, toggle_name.clone());
                        cx.notify();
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

    /// The Workflow header's Template action: the repository's existing
    /// Workflow editor in Repos, with the view being left pushed for Back.
    fn render_rail_template(&self, run: &Run, cx: &mut Context<Self>) -> AnyElement {
        let repo = run.key.repo.clone();
        div()
            .id("flow-rail-template")
            .debug_selector(|| "flow-rail-template".into())
            .a11y_button("Template")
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
            .tooltip(tooltip_text(
                "Open this repository's workflow editor in Repos.",
            ))
            .on_click(cx.listener(move |this, _, window, cx| {
                this.open_run_template(repo.clone(), window, cx);
            }))
            .child(icon(
                "icons/icon-external.svg",
                px(theme::scaled(14.)),
                theme::text_muted(),
            ))
            .child("Template")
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
                .child("No pinned workflow to show.")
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
        let id_for_click = step.id.clone();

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
                this.select_rail_step(id_for_click.clone(), None, window, cx);
            }));
        if has_lanes {
            let toggle_selector = format!("flow-rail-step-toggle-{}", step.id);
            let toggle_run = run.key.clone();
            let toggle_step = step.id.clone();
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
                .on_click(cx.listener(move |this, _, _, cx| {
                    cx.stop_propagation();
                    this.view_state
                        .toggle_step_lanes(&toggle_run, &toggle_step, lanes_open);
                    cx.notify();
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
                this.select_rail_step(step_id.clone(), Some(number), window, cx);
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
                let id_for_click = step.id.clone();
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
                            this.select_rail_step(id_for_click.clone(), None, window, cx);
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
