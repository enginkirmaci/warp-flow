//! Small pieces the workflow screen is built from: the graph a new repository
//! starts with, the words and chips its rows draw, and the controls beside the
//! form.
//!
//! These are the editor's helpers rather than its state: the screen owns the
//! working copy, the selection and the fields in `workflow`, and the rows in
//! `fields` and the frame in `render` reach for these by name.

use std::time::SystemTime;

use gpui::prelude::*;
use gpui::{AnyElement, App, FontWeight, SharedString, Window, div, px};
use warp_flow_core::graph::{Edge, Step, StepKind, Trigger, Workflow};
use warpui_kit_core::controls;
use warpui_kit_core::shell;
use warpui_kit_core::{A11y, icon, motion, tooltip::tooltip_text};

use crate::store::{self, StepState};
use crate::theme;
use crate::ui::select::Choice;

use super::{FIELD_ROW_HEIGHT, LABEL_WIDTH, SCHEMA};

/// The step's value as a row of its list: the value itself is offered when the
/// catalog does not publish it, so an old file's name is visible and clearable
/// instead of silently missing from a list that shows nothing selected.
pub(super) fn with_current(mut choices: Vec<Choice>, value: Option<&str>) -> Vec<Choice> {
    if let Some(value) = value
        && !choices.iter().any(|choice| choice.value == value)
    {
        choices.insert(
            0,
            Choice::new(value).with_hint(Some("not in the catalog".to_owned())),
        );
    }
    choices
}

/// Keep a step's harness, model and effort consistent after a pick.
///
/// The three cascade, so a pick can invalidate what the step still holds: a
/// model its harness does not publish, and an effort its model does not offer,
/// are names the engine would refuse at dispatch. Dropping them here means the
/// form never shows a graph that cannot run.
///
/// An empty catalog is skipped rather than trusted: it means the door has never
/// answered, and a person clearing a harness must not lose the model and effort
/// a file still names.
pub(super) fn settle_catalog_fields(step: &mut Step, catalog: &[store::CatalogEntry]) {
    if catalog.is_empty() {
        return;
    }
    if let Some(model) = step.model.clone() {
        let harness = match step.harness.as_deref() {
            Some(id) => catalog.iter().find(|harness| harness.id == id),
            None => catalog
                .iter()
                .find(|harness| harness.models.iter().any(|entry| entry.key == model)),
        };
        let published =
            harness.is_some_and(|harness| harness.models.iter().any(|entry| entry.key == model));
        if !published {
            step.model = None;
        }
    }
    // An agent belongs to the harness the step names: a harness change drops
    // an agent the new harness does not publish as selectable. A harness whose
    // agent list the door did not answer (or an unset harness) leaves the
    // value alone, so a hand-written file never loses a name the form cannot
    // check.
    if let Some(id) = step.harness.as_deref()
        && let Some(harness) = catalog.iter().find(|harness| harness.id == id)
        && !harness.agents.is_empty()
        && let Some(agent) = step.agent.clone()
        && !harness
            .agents
            .iter()
            .any(|candidate| candidate.selectable() && candidate.name == agent)
    {
        step.agent = None;
    }
    // an effort without a model is a graph `validate` refuses
    if step.model.is_none() {
        step.effort = None;
        return;
    }
    if let Some(effort) = step.effort.clone() {
        let offered = step
            .model
            .as_deref()
            .and_then(|model| {
                catalog
                    .iter()
                    .flat_map(|harness| harness.models.iter())
                    .find(|entry| entry.key == model)
            })
            .is_some_and(|entry| entry.variants.contains(&effort));
        if !offered {
            step.effort = None;
        }
    }
}

/// The word a step kind shows.
pub(super) fn kind_word(kind: StepKind) -> &'static str {
    crate::ui::graph::kind_word(kind)
}

/// The glyph a step kind draws: a terminal for harness, the gate, the question
/// mark and the merge arrows.
pub(super) fn kind_glyph(kind: StepKind) -> &'static str {
    match kind {
        StepKind::Harness => "icons/icon-terminal.svg",
        StepKind::Gate => "icons/icon-gate.svg",
        StepKind::Question => "icons/icon-help.svg",
        StepKind::Merge => "icons/icon-merge.svg",
        StepKind::Summary => "icons/icon-file.svg",
        StepKind::Cleanup => "icons/icon-trash.svg",
    }
}

/// The index of the step's sibling `delta` places away, if it has one.
///
/// Siblings share a parent — the first step either of them names, or neither
/// naming one — and only the declaration order moves: a step's dependencies are
/// never edited, so the arrows cannot reshape the tree. `None` is what keeps the
/// button off.
pub(super) fn sibling_index(graph: &Workflow, index: usize, delta: isize) -> Option<usize> {
    let parent = graph
        .steps
        .get(index)?
        .depends_on
        .as_ref()?
        .first()
        .cloned();
    let is_sibling = |other: &Step| {
        other
            .depends_on
            .as_ref()
            .and_then(|deps| deps.first())
            .cloned()
            == parent
    };
    if delta < 0 {
        graph.steps.iter().take(index).rposition(is_sibling)
    } else {
        (index.saturating_add(1)..graph.steps.len())
            .find(|sibling| is_sibling(&graph.steps[*sibling]))
    }
}

/// One of the two defaults in the dependency row: "All above" or "Nothing".
///
/// The chips are deliberately the same size and shape as a step's chip, because
/// they are the same kind of choice: which of the three states the step is in.
/// One of them is always lit, so the state is never implied by the absence of a
/// chip.
pub(super) fn mode_chip(
    selector: String,
    label: String,
    accessible: String,
    selected: bool,
    on_click: impl Fn(&gpui::ClickEvent, &mut Window, &mut App) + 'static,
) -> AnyElement {
    div()
        .id(SharedString::from(selector.clone()))
        .debug_selector(move || selector.clone())
        .a11y_option(accessible, selected)
        .cursor_pointer()
        .px(px(8.))
        .py(px(3.))
        .rounded(px(6.))
        .border_1()
        .border_color(if selected {
            theme::accent()
        } else {
            theme::hairline()
        })
        .text_size(px(theme::font_control()))
        .font_family(theme::code_font())
        .text_color(if selected {
            theme::text()
        } else {
            theme::text_muted()
        })
        .hover(|style| style.bg(theme::raised()))
        .on_click(on_click)
        .child(label)
        .into_any_element()
}

/// A field row: the form's 112-wide label column and whatever the field
/// draws. `chips` starts the label at the row's top, because a chip row grows
/// to a second line and a centred label would drift to its middle.
pub(super) fn label_row(
    id: &'static str,
    label: &'static str,
    chips: bool,
) -> gpui::Stateful<gpui::Div> {
    let mut label_column = div()
        .flex_shrink_0()
        .w(px(theme::scaled(LABEL_WIDTH)))
        .text_size(px(theme::font_label()))
        .text_color(theme::text_dim())
        .child(label);
    let mut row = div()
        .id(SharedString::from(id))
        .role(gpui::Role::Group)
        .aria_label(label)
        .flex()
        .gap(px(12.))
        .min_h(px(theme::scaled(FIELD_ROW_HEIGHT)))
        .py(px(6.));
    if chips {
        // A row of chips grows to a second line, so its label starts at the
        // row's top; the budget's single field centres instead.
        row = row.items_start();
        label_column = label_column.pt(px(3.));
    } else {
        row = row.items_center();
    }
    row.child(label_column)
}

/// One chip: a step the selected step may wait for or loop back to, an edge
/// trigger, a budget. Its accessible name says what a press would do rather
/// than which step it is.
pub(super) fn step_chip(
    selector: String,
    label: String,
    accessible: String,
    selected: bool,
    on_click: impl Fn(&gpui::ClickEvent, &mut Window, &mut gpui::App) + 'static,
) -> AnyElement {
    div()
        .id(SharedString::from(selector.clone()))
        .debug_selector(move || selector.clone())
        .a11y_toggle(accessible, selected)
        .cursor_pointer()
        .px(px(8.))
        .py(px(3.))
        .rounded(px(6.))
        .border_1()
        .border_color(if selected {
            theme::accent()
        } else {
            theme::hairline()
        })
        .text_size(px(theme::font_control()))
        .font_family(theme::code_font())
        .text_color(if selected {
            theme::text()
        } else {
            theme::text_muted()
        })
        .hover(|style| style.bg(theme::raised()))
        .on_click(on_click)
        .child(label)
        .into_any_element()
}

/// A step's list meta: `harness · once per task · after code`.
///
/// The dependency it names is the step's parent in the tree; any others are
/// chips beside the meta, because the row has no width for a list of names. A
/// rework edge is named right after the kind, where a row's truncation cannot
/// hide it: the loop is the one thing about a step the tree's shape does not
/// already say.
pub(super) fn step_meta(step: &Step) -> String {
    let cadence = if step.per_task {
        "once per task"
    } else {
        "once"
    };
    // Three states, three words: an omitted set follows the file's own order, an
    // empty one is a root, and a list names the step it leaves from.
    let after = match &step.depends_on {
        None => "after all above".to_owned(),
        Some(named) => match named.first() {
            Some(first) => format!("after {first}"),
            None => "first".to_owned(),
        },
    };
    // Every edge is named, because a loop is the one thing the row's position
    // in the list does not already say.
    let loops = if step.edges.is_empty() {
        String::new()
    } else {
        let targets: Vec<String> = step
            .edges
            .iter()
            .map(|edge| format!("returns to {}", edge.to))
            .collect();
        format!("{} · ", targets.join(" · "))
    };
    format!("{} · {loops}{cadence} · {after}", kind_word(step.kind))
}

/// A log step's list meta, when the file that named it is gone.
pub(super) fn log_step_meta(step: &store::StepView) -> String {
    let cadence = if step.per_task {
        "once per task"
    } else {
        "once"
    };
    let kind = step.kind.map(kind_word).unwrap_or("step");
    if step.detail.is_empty() {
        format!("{kind} · {cadence}")
    } else {
        format!("{kind} · {cadence} · {}", step.detail)
    }
}

/// One step of the default document: every field at its quiet default, off,
/// and the dependency state the caller chooses.
///
/// `depends_on` is `None` for "wait for every step above", `Some(&[])` for a
/// deliberate root, and `Some(&[...])` for a named set (ADR-0018).
fn new_step(id: &str, kind: StepKind, depends_on: Option<&[&str]>) -> Step {
    Step {
        id: id.to_owned(),
        kind,
        // The accepted default is a menu, not a scaffold: a step arrives off,
        // and a person turns on the pipeline their repository has.
        enabled: false,
        skill: None,
        harness: None,
        model: None,
        effort: None,
        agent: None,
        disable_mcp: false,
        command: None,
        command_windows: None,
        cwd: None,
        timeout_secs: None,
        depends_on: depends_on.map(|named| named.iter().map(|id| (*id).to_owned()).collect()),
        produces: None,
        edges: Vec::new(),
        per_task: false,
        ask: None,
        options: None,
        mode: None,
        push: false,
        on_conflict: None,
        on_gate_failed: None,
    }
}

/// The graph a repository with no `workflow.toml` starts from: the known
/// pipeline, every step switched off.
///
/// A new repository's editor is a menu, not a scaffold: a person enables the
/// steps their project has instead of deleting the ones it does not. The shape
/// mirrors this repository's own `.flow/workflow.toml` — analyze the request
/// and write the plan (ADR-0022), let a person approve it, then per-task code,
/// the CI checks cheapest first, review and its return to code, the bump
/// gate, the merge with its conflict and gate-failure repair steps (ADR-0020,
/// ADR-0024), the closing summary, the result approval and cleanup (ADR-0021).
///
/// The gate commands are language-neutral `REPLACE:` placeholders: a repository
/// of any ecosystem enables the steps it has and writes its own commands, and
/// the shipped example guide carries recipes for the common toolchains. The
/// merge names no repair step while every step is off: validation refuses a
/// named step that is disabled, so a person turns the pair on and names the
/// step in the merge's form.
pub(super) fn new_graph() -> Workflow {
    let harness =
        |id: &str, skill: &str, produces: Option<&str>, per_task: bool, on: Option<&[&str]>| {
            let mut step = new_step(id, StepKind::Harness, on);
            step.skill = Some(skill.to_owned());
            step.produces = produces.map(str::to_owned);
            step.per_task = per_task;
            step
        };
    let gate = |id: &str, command: &str, timeout_secs: u64, per_task: bool, on: Option<&[&str]>| {
        let mut step = new_step(id, StepKind::Gate, on);
        step.command = Some(command.to_owned());
        step.cwd = Some(".".to_owned());
        step.timeout_secs = Some(timeout_secs);
        step.per_task = per_task;
        step
    };
    // The file is the pipeline (ADR-0018): a step that names nothing waits for
    // every step above it, so the header reads downwards and only the chains
    // name their parents. `bump` and `merge` name nothing on purpose — that is
    // what makes them the joins under the task lane.
    let mut steps = vec![
        // The request is read once and the whole plan comes out of this one
        // session: the spec and the task files (ADR-0022).
        harness("analyze", "analyze", Some("spec.md"), false, None),
        {
            let mut approve = new_step("approve-plan", StepKind::Question, None);
            // The shipped template pairs the approval with a return to
            // `analyze`, and the menu keeps the pair: a person who turns both
            // on gets a rejection that rewrites the plan from the answer's
            // detail instead of a dead stop.
            approve.edges.push(Edge {
                to: "analyze".to_owned(),
                when: Trigger::AnswerNo,
                max: Some(2),
                on_exhausted: None,
            });
            approve
        },
        harness("code", "code", None, true, None),
        // The CI checks run cheapest first, so a task fails on a mismatch or
        // formatting before it spends half an hour in the test suite. Each
        // names the step it measures, so the lane hangs off `code` rather than
        // off the header above it.
        gate(
            "version",
            "REPLACE: the repository's version consistency check",
            300,
            true,
            Some(&["code"]),
        ),
        gate(
            "format",
            "REPLACE: the repository's format check",
            300,
            true,
            Some(&["version"]),
        ),
        gate(
            "lint",
            "REPLACE: the repository's lint or build check",
            1800,
            true,
            Some(&["format"]),
        ),
        gate(
            "test",
            "REPLACE: the repository's test command",
            1800,
            true,
            Some(&["lint"]),
        ),
        {
            let mut review = harness("review", "review", Some("review.md"), true, Some(&["test"]));
            // A `changes` verdict sends the task back to its code session
            // (ADR-0016); the budget bounds how many rounds a review may ask
            // for before the run stops instead of circling.
            review.edges.push(Edge {
                to: "code".to_owned(),
                when: Trigger::VerdictChanges,
                max: Some(3),
                on_exhausted: None,
            });
            review
        },
    ];
    // The version moves once, before the queue lands anything, and a script
    // does the mechanical work: the bump is a gate, not a session. It is not
    // per task, because two task branches that each bumped the same file would
    // conflict on the second merge. Merge is the barrier after it and summary
    // is the run's closing report.
    steps.push(gate(
        "bump",
        "REPLACE: the repository's version bump",
        300,
        false,
        None,
    ));
    // A conflicted merge hands the branch to the step it names (ADR-0020): the
    // step is declared after the merge and depends on it alone, so the run
    // draws the return. The menu offers the step but no merge names it: a
    // named step must be enabled, and this document arrives with every step
    // off, so naming it here would be a graph the editor refuses to save. A
    // person turns the pair on, names the step in the merge's form, and the
    // shipped template does both already.
    let mut merge = new_step("merge", StepKind::Merge, None);
    merge.per_task = true;
    merge.mode = Some("local".to_owned());
    merge.push = false;
    steps.push(merge);
    steps.push(harness(
        "resolve-conflict",
        "merge-conflict",
        None,
        true,
        Some(&["merge"]),
    ));
    // A failed per-task gate can be handed to a step the same way (ADR-0024):
    // the menu offers it off and unnamed, and the person turns the pair on and
    // names it in the merge's form. The shipped template does both already.
    steps.push(harness(
        "fix-gates",
        "fix-gates",
        None,
        true,
        Some(&["merge"]),
    ));
    // The closing report is written after the merge, and a person approves it
    // before cleanup removes the branches it describes (ADR-0021): the chain
    // is summary → approve-result → cleanup. `approve-result` deliberately has
    // no edge: the work is already on main, so a rejection blocks the run — and
    // with it the cleanup — for a person to look at.
    let mut summary = new_step("summary", StepKind::Summary, Some(&["merge"]));
    summary.produces = Some("summary.md".to_owned());
    steps.push(summary);
    steps.push(new_step(
        "approve-result",
        StepKind::Question,
        Some(&["summary"]),
    ));
    steps.push(new_step(
        "cleanup",
        StepKind::Cleanup,
        Some(&["approve-result"]),
    ));
    Workflow {
        schema: SCHEMA,
        name: "implement".to_owned(),
        revision: 1,
        max_parallel: 2,
        steps,
        repo_map_cmd: None,
        repo_map: Default::default(),
        env: Default::default(),
        reviewer_read_only: true,
    }
}

/// Rename step `index` to `new_id` and carry every graph reference to its old
/// id along in the same mutation: explicit `depends_on` lists (leaving an
/// omitted `None` and an empty `Some([])` untouched), loop edges' `to`,
/// `on_conflict` and `on_gate_failed`. Returns the old id when a rename
/// happened, or `None` when the index or value needed no change.
pub(super) fn rename_step_references(
    graph: &mut Workflow,
    index: usize,
    new_id: &str,
) -> Option<String> {
    let old_id = graph.steps.get(index)?.id.clone();
    if old_id == new_id {
        return None;
    }
    graph.steps[index].id = new_id.to_owned();
    for step in &mut graph.steps {
        if let Some(deps) = step.depends_on.as_mut() {
            for dep in deps.iter_mut() {
                if dep == &old_id {
                    *dep = new_id.to_owned();
                }
            }
        }
        for edge in &mut step.edges {
            if edge.to == old_id {
                edge.to = new_id.to_owned();
            }
        }
        if step.on_conflict.as_deref() == Some(old_id.as_str()) {
            step.on_conflict = Some(new_id.to_owned());
        }
        if step.on_gate_failed.as_deref() == Some(old_id.as_str()) {
            step.on_gate_failed = Some(new_id.to_owned());
        }
    }
    Some(old_id)
}

/// The step's state as a pill: the run's reading of what that step did.
pub(super) fn state_pill(state: StepState, step: &str) -> AnyElement {
    let (hue, glyph) = match state {
        StepState::Done => (theme::ADD, "icons/icon-check.svg"),
        StepState::Running => (theme::BEHIND, "icons/icon-spinner.svg"),
        StepState::Failed => (theme::DANGER, "icons/icon-close.svg"),
        StepState::Waiting => (theme::CHANGES, "icons/icon-shield.svg"),
        StepState::Idle => (theme::text_muted(), "icons/icon-play.svg"),
        StepState::Skipped => (theme::text_muted(), "icons/icon-minus.svg"),
        StepState::Held => (theme::CHANGES, "icons/icon-shield.svg"),
    };
    let mut pill = div()
        .flex()
        .items_center()
        .gap(px(5.))
        .h(px(theme::scaled(theme::CHIP_HEIGHT)))
        .px(px(8.))
        .rounded_full()
        .text_size(px(theme::font_meta()))
        .font_weight(FontWeight::MEDIUM)
        .text_color(hue);
    pill = if matches!(state, StepState::Idle | StepState::Skipped) {
        pill.bg(theme::raised())
    } else {
        pill.bg(theme::tint(hue))
    };
    let glyph = if state == StepState::Running {
        motion::spinner(
            format!("flow-workflow-spinner-{step}"),
            "icons/icon-spinner.svg",
            px(theme::icon_tiny()),
            hue,
        )
    } else {
        icon(glyph, px(theme::icon_tiny()), hue).into_any_element()
    };
    pill.child(glyph)
        .child(state.label().to_owned())
        .into_any_element()
}

/// A quiet pill-sized word: `missing`, `not run yet`.
pub(super) fn quiet_word(text: &str) -> AnyElement {
    div()
        .flex_shrink_0()
        .flex()
        .items_center()
        .h(px(theme::CHIP_HEIGHT))
        .px(px(8.))
        .rounded_full()
        .bg(theme::raised())
        .text_size(px(theme::font_meta()))
        .text_color(theme::text_muted())
        .child(text.to_owned())
        .into_any_element()
}

/// A centred empty state: the glyph, the word and the next step.
///
/// The glyph is the ladder's largest step, so it grows with the text factor
/// like everything beside it: a hand-sized 28 sat off the `icon_*` steps and
/// stayed put when the reader moved the text size.
pub(super) fn empty_state(glyph: &str, title: &str, line: &str) -> AnyElement {
    div()
        .flex()
        .flex_col()
        .items_center()
        .justify_center()
        .gap(px(6.))
        .p(px(20.))
        .child(icon(glyph, px(theme::icon_large()), theme::text_muted()))
        .child(
            div()
                .text_size(px(theme::font_heading()))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(theme::text())
                .child(title.to_owned()),
        )
        .child(
            div()
                .text_align(gpui::TextAlign::Center)
                .text_size(px(theme::font_sub()))
                .text_color(theme::text_muted())
                .child(line.to_owned()),
        )
        .into_any_element()
}

/// A value at the control step in the UI face, so it reads heavier than the
/// label beside it.
pub(super) fn value_word(text: &str) -> AnyElement {
    div()
        .text_size(px(theme::font_control()))
        .text_color(theme::text())
        .child(text.to_owned())
        .into_any_element()
}

/// A value in the code face, or the design's dash when there is none.
pub(super) fn mono_or_dash(value: Option<&str>) -> AnyElement {
    match value.filter(|value| !value.trim().is_empty()) {
        Some(value) => div()
            .font_family(theme::code_font())
            .text_size(px(theme::font_mono_meta()))
            .text_color(theme::text())
            .child(value.to_owned())
            .into_any_element(),
        None => div()
            .text_size(px(theme::font_meta()))
            .text_color(theme::text_muted())
            .child("—")
            .into_any_element(),
    }
}

/// A quiet text action: a link-shaped control at the control step.
pub(super) fn action_link(
    id: &'static str,
    label: &'static str,
    hint: Option<&'static str>,
    on_click: impl Fn(&gpui::ClickEvent, &mut Window, &mut gpui::App) + 'static,
) -> AnyElement {
    let mut link = div()
        .id(SharedString::from(id))
        .debug_selector(move || id.to_owned())
        .a11y_button(label)
        .cursor_pointer()
        .flex()
        .items_center()
        .h(px(theme::scaled(shell::CONTROL_HEIGHT)))
        .px(px(6.))
        .rounded(px(6.))
        .text_size(px(theme::font_control()))
        .text_color(theme::accent_ink())
        .hover(|style| style.text_color(theme::text()))
        .on_click(on_click);
    if let Some(hint) = hint {
        link = link.tooltip(tooltip_text(hint));
    }
    link.child(label).into_any_element()
}

/// One ghost icon control at the control height, under its own selector.
///
/// A disabled control wears no handler at all: the arrows are off when the
/// selected step has no sibling, and a button that dims but still acts would be
/// a lie about what the click did.
pub(super) fn icon_action(
    id: &'static str,
    label: &'static str,
    glyph: &'static str,
    enabled: bool,
    on_click: impl Fn(&gpui::ClickEvent, &mut Window, &mut gpui::App) + 'static,
) -> AnyElement {
    let button = controls::icon_button(SharedString::from(id), label)
        .debug_selector(move || id.to_owned())
        .tooltip(tooltip_text(label));
    // A disabled arrow wears no handler: a step with no sibling to trade places
    // with has nowhere to go, and a control that dims but still acts is a lie.
    let button = if enabled {
        button.on_click(on_click)
    } else {
        button.opacity(0.5).cursor_default()
    };
    button
        .child(icon(glyph, px(theme::icon_small()), theme::text_muted()))
        .into_any_element()
}

/// The file's clock, as the Revisions card writes it: `19:06`.
pub(super) fn time_of_day() -> String {
    let stamp = warp_flow_core::run::timestamp(SystemTime::now());
    match stamp.split_once('T') {
        Some((_, time)) => time.chars().take(5).collect(),
        None => stamp,
    }
}

/// Write a repaired graph over a file that did not parse when it was opened.
///
/// This is only reached after an explicit Save in the repair flow, and only
/// after the editor parsed and validated the repaired text. The raw bytes are
/// compared with what the screen opened: if anything changed the file outside
/// the editor, the repair is refused instead of silently overwriting a newer
/// hand-edit. The repaired graph is appended as the next revision through the
/// same atomic, validating write the engine uses.
pub(super) fn save_repaired_workflow(
    graph: &Workflow,
    path: &std::path::Path,
    original: &str,
) -> warp_flow_core::Result<Workflow> {
    let current = std::fs::read_to_string(path)
        .map_err(|error| warp_flow_core::Error::Workflow(format!("{}: {error}", path.display())))?;
    if current != original {
        return Err(warp_flow_core::Error::Workflow(format!(
            "{}: the file changed on disk; reload before saving",
            path.display()
        )));
    }
    let next = graph.next_revision();
    next.write(path)?;
    Ok(next)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rename_step_references_carries_all_links_and_keeps_dependency_modes() {
        let mut graph = new_graph();
        let old_id = graph.steps[0].id.clone();
        graph.steps[1].depends_on = Some(vec![old_id.clone(), "other".to_owned()]);
        graph.steps[2].depends_on = Some(Vec::new());
        graph.steps[3].depends_on = None;
        graph.steps[1].edges = vec![Edge {
            to: old_id.clone(),
            when: Trigger::Blocked,
            max: Some(1),
            on_exhausted: None,
        }];
        graph.steps[4].on_conflict = Some(old_id.clone());
        graph.steps[4].on_gate_failed = Some(old_id.clone());
        // An explicit dependency on the step itself (not the target's own list)
        // must also follow the rename.
        graph.steps[0].depends_on = Some(vec![old_id.clone()]);

        let renamed = rename_step_references(&mut graph, 0, "plan");
        assert_eq!(renamed.as_deref(), Some(old_id.as_str()));
        assert_eq!(graph.steps[0].id, "plan");
        assert_eq!(
            graph.steps[0].depends_on,
            Some(vec!["plan".to_owned()]),
            "references from the renamed step itself follow the new id"
        );
        assert_eq!(
            graph.steps[1].depends_on,
            Some(vec!["plan".to_owned(), "other".to_owned()])
        );
        assert_eq!(graph.steps[2].depends_on, Some(Vec::new()));
        assert_eq!(graph.steps[3].depends_on, None, "All above stays omitted");
        assert_eq!(graph.steps[1].edges[0].to, "plan");
        assert_eq!(graph.steps[4].on_conflict.as_deref(), Some("plan"));
        assert_eq!(graph.steps[4].on_gate_failed.as_deref(), Some("plan"));
    }

    #[test]
    fn rename_step_references_is_a_noop_for_same_id_or_missing_index() {
        let mut graph = new_graph();
        let before = graph.clone();
        let id = graph.steps[0].id.clone();
        assert_eq!(rename_step_references(&mut graph, 0, &id), None);
        assert_eq!(rename_step_references(&mut graph, 999, "next"), None);
        assert_eq!(graph, before);
    }
}
