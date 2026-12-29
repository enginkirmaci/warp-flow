//! The workflow screen's frame: the graph column, the inspector and the
//! read-only reading of a run's pinned revision.
//!
//! The rows the inspector draws live in `fields`; the screen's own state and
//! the graph mutations stay in `workflow`. This module only decides what the
//! screen looks like at a given state.

use gpui::prelude::*;
use gpui::{
    AnyElement, Context, Entity, FontWeight, IntoElement, Render, SharedString, Window, div, px,
    relative,
};
use gpui_kit::TestSupportExt as _;
use gpui_kit::component::input::InputState;
use warp_flow_core::graph::{DEFAULT_QUESTION_ASK, StepKind, Workflow};
use warpui_kit_core::controls::{self, BtnKind};
use warpui_kit_core::field;
use warpui_kit_core::settings as kit;
use warpui_kit_core::shell;
use warpui_kit_core::{A11y as _, icon, tooltip::tooltip_text};

use crate::store;
use crate::theme;
use crate::ui::screens::placeholder;

use super::helpers::{
    action_link, empty_state, icon_action, kind_glyph, kind_word, mono_or_dash, quiet_word,
    state_pill, step_chip, value_word,
};
use super::validate;
use super::{
    CARD_HEAD_HEIGHT, CATALOG_FIELDS, DIAGRAM_MAX_SHARE, DIAGRAM_MIN_WIDTH, INSPECTOR_MIN_WIDTH,
    LABEL_WIDTH, LIST_HEAD_HEIGHT, Place, REVISION_ROW_HEIGHT, StepFacts, VALUE_ROW_HEIGHT,
    WorkflowScreen,
};

impl WorkflowScreen {
    /// The 320 step list, in document order.
    fn render_list(&self, facts: &[StepFacts], cx: &mut Context<Self>) -> AnyElement {
        // The read-only head names the revision the run uses; when the folder
        // no longer carries it, `run.md`'s own record is the only name there is.
        let version = match &self.graph {
            Some(graph) => format!("{}@{}", graph.name, graph.revision),
            None => self
                .run
                .as_ref()
                .map(|run| run.run.workflow.clone())
                .filter(|workflow| !workflow.trim().is_empty() && workflow != "—")
                .unwrap_or_else(|| "workflow.toml".to_owned()),
        };
        let mut head = div()
            .flex_shrink_0()
            .flex()
            .items_center()
            .gap(px(8.))
            .h(px(theme::scaled(LIST_HEAD_HEIGHT)))
            .px(px(14.))
            .border_b_1()
            .border_color(theme::hairline())
            .child(
                div()
                    .debug_selector(|| "flow-screen-workflow".into())
                    .flex_shrink_0()
                    .text_size(px(theme::font_meta()))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(theme::text_dim())
                    .child(format!("{} steps", facts.len())),
            )
            .child(div().flex_1());
        if self.read_only {
            head = head.child(
                div()
                    .flex_shrink_0()
                    .font_family(theme::code_font())
                    .text_size(px(theme::font_mono_meta()))
                    .text_color(theme::text_muted())
                    .child(version),
            );
        } else if let Some(graph) = &self.graph {
            // A file that failed to parse has no working copy to edit: an Add
            // link would only lead to a save that replaces the graph a person
            // wrote. The links belong to a graph the editor is actually holding.
            head = head.child(action_link(
                "flow-workflow-add-front",
                "At the start",
                Some("Add a step that waits for nothing."),
                cx.listener(|this, _, _, cx| this.add_step(Place::Front, cx)),
            ));
            // "After" needs a selected step; a zero-step graph offers only the
            // two ends until there is something to insert after.
            if graph.steps.get(self.selected).is_some() {
                head = head.child(action_link(
                    "flow-workflow-add",
                    "After",
                    Some("Add a step that waits for the selected one."),
                    cx.listener(|this, _, _, cx| this.add_step(Place::After, cx)),
                ));
            }
            head = head.child(action_link(
                "flow-workflow-add-end",
                "At the end",
                Some("Add a step at the end that waits for every step above it"),
                cx.listener(|this, _, _, cx| this.add_step(Place::End, cx)),
            ));
        }

        // The picture decides the column's width: a fork the file draws must
        // not be clipped by a number chosen for the shipped pipeline. The
        // inspector keeps the rest of the pane, and a graph wider than that
        // share scrolls sideways rather than squeezing the form beside it.
        let (diagram, diagram_width) = match &self.graph {
            Some(graph) => {
                // The picture is built at the shell's scale: a larger text size
                // grows the labels inside the boxes, so the boxes, the gaps and
                // the lanes grow with them.
                let layout = crate::ui::graph::live_layout(graph);
                let width = layout.column_width();
                (self.render_diagram(&layout, cx), width)
            }
            None => (
                empty_state(
                    "icons/icon-flow.svg",
                    "No graph",
                    "The file could not be read, so there is no picture to draw.",
                ),
                theme::scaled(DIAGRAM_MIN_WIDTH),
            ),
        };
        div()
            .id("flow-workflow-column")
            .debug_selector(|| "flow-workflow-column".into())
            .flex()
            .flex_col()
            .flex_shrink(1.)
            .w(px(diagram_width))
            .min_w(px(DIAGRAM_MIN_WIDTH))
            .max_w(relative(DIAGRAM_MAX_SHARE))
            .h_full()
            .min_h_0()
            .bg(theme::surface())
            .border_r_1()
            .border_color(theme::hairline())
            .when(!self.read_only, |column| {
                column.child(
                    div()
                        .debug_selector(|| "flow-workflow-diagram-head".into())
                        .flex()
                        .items_center()
                        .gap(px(8.))
                        .px(px(theme::scaled(shell::DETAIL_PADDING)))
                        .pt(px(14.))
                        .pb(px(6.))
                        .min_w_0()
                        .child(
                            div()
                                .debug_selector(|| "flow-workflow-diagram-title".into())
                                .flex_shrink_0()
                                .text_size(px(theme::font_meta()))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(theme::text_dim())
                                .child("Flow diagram"),
                        )
                        .child(
                            div()
                                .debug_selector(|| "flow-workflow-diagram-hint".into())
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .text_size(px(theme::font_meta()))
                                .text_color(theme::text_muted())
                                .child("Arrows read downwards; accent arrows loop back"),
                        )
                        .child(
                            div()
                                .debug_selector(|| "flow-workflow-legend".into())
                                .flex_shrink_0()
                                .flex()
                                .items_center()
                                .gap(px(5.))
                                .text_size(px(theme::font_micro()))
                                .text_color(theme::text_muted())
                                .child(div().w(px(12.)).h(px(2.)).bg(theme::line_strong()))
                                .child("depends on")
                                .child(div().w(px(12.)).h(px(2.)).bg(theme::accent()))
                                .child("loop back")
                                .child(div().w(px(12.)).h(px(2.)).bg(theme::text()))
                                .child("selected step's links"),
                        ),
                )
            })
            .child(head)
            .child(
                div()
                    .id("flow-workflow-steps")
                    .debug_selector(|| "flow-workflow-steps".into())
                    .role(gpui::Role::List)
                    .track_focus(&self.focus)
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .overflow_x_scroll()
                    .track_scroll(&self.list_scroll)
                    .px(px(theme::scaled(crate::ui::graph::DIAGRAM_PADDING)))
                    .py(px(theme::scaled(crate::ui::graph::DIAGRAM_PADDING)))
                    .child(diagram),
            )
            .into_any_element()
    }

    /// The graph as a picture: a node per step, an arrow per dependency, and a
    /// loop per edge.
    ///
    /// The picture is the editor's list. A node is the row: pressing it selects
    /// the step and the inspector beside it becomes that step's fields. A
    /// disabled step is drawn muted, and a loop is drawn in the accent colour
    /// because it is the one thing the node's position does not say.
    fn render_diagram(
        &self,
        layout: &crate::ui::graph::Layout,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let run = self.run.as_ref();
        let selected = self
            .graph
            .as_ref()
            .and_then(|graph| graph.steps.get(self.selected))
            .map(|step| step.id.as_str());
        let selected_edge = self.step().and_then(|step| {
            self.focused_edge
                .and_then(|index| step.edges.get(index))
                .map(|edge| (step.id.as_str(), edge.to.as_str(), edge.when))
        });
        let metrics = layout.metrics();
        let node_ids: Vec<String> = layout.nodes.iter().map(|node| node.id.clone()).collect();
        let selected_owned = selected.map(str::to_owned);
        let focused_edge =
            selected_edge.map(|(from, to, when)| (from.to_owned(), to.to_owned(), when));
        let mut stage = div()
            .debug_selector(|| "flow-workflow-diagram".into())
            .relative()
            .w(px(layout.width))
            .h(px(layout.height))
            .child(crate::ui::graph::paint(
                layout.clone(),
                (0., 0.),
                move |link| {
                    let from = node_ids
                        .get(link.from)
                        .map(String::as_str)
                        .unwrap_or_default();
                    let to = node_ids
                        .get(link.to)
                        .map(String::as_str)
                        .unwrap_or_default();
                    if let Some((wanted_from, wanted_to, when)) = &focused_edge
                        && wanted_from == from
                        && wanted_to == to
                        && link.trigger == Some(*when)
                    {
                        return theme::accent_ink().into();
                    }
                    let incident = selected_owned
                        .as_deref()
                        .is_some_and(|selected| selected == from || selected == to);
                    if link.trigger.is_some() {
                        // A declared loop: the accent lane is the shape a
                        // dependency never draws.
                        if incident {
                            theme::accent_ink().into()
                        } else {
                            theme::accent().into()
                        }
                    } else if link.back {
                        // A dependency on a step that is not above is a cycle
                        // drawn mid-edit; it is never a declared loop.
                        theme::WARN.into()
                    } else if incident {
                        // Dependencies touching the selected step read brighter
                        // than the rest of the downward flow.
                        theme::text().into()
                    } else {
                        theme::line_strong().into()
                    }
                },
            ));
        for node in &layout.nodes {
            let selector = format!("flow-workflow-step-{}", node.index);
            let is_selected = selected == Some(node.id.as_str());
            let mark = format!("flow-workflow-selected-{}", node.index);
            let state = run
                .and_then(|run| run.run.steps.iter().find(|step| step.id == node.id))
                .map(|step| step.state);
            let label = format!(
                "Step {}, {}{}",
                node.id,
                kind_word(node.kind),
                if node.enabled { "" } else { ", disabled" }
            );
            let enabled = node.enabled;
            let step_id = node.id.clone();
            let mut card =
                div()
                    .id(SharedString::from(selector.clone()))
                    .debug_selector({
                        let selector = selector.clone();
                        move || selector.clone()
                    })
                    .a11y_option(label.clone(), is_selected)
                    .test_support()
                    .absolute()
                    .left(px(node.x))
                    .top(px(node.y))
                    .w(px(metrics.node_w))
                    .h(px(metrics.node_h))
                    .px(px(metrics.node_padding))
                    .rounded(px(8.))
                    .border_1()
                    .border_color(if is_selected {
                        theme::accent()
                    } else {
                        theme::hairline()
                    })
                    .bg(if is_selected {
                        theme::raised()
                    } else {
                        theme::surface()
                    })
                    .cursor_pointer()
                    .flex()
                    .flex_col()
                    .justify_center()
                    .gap(px(2.))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        let Some(index) = this.graph.as_ref().and_then(|graph| {
                            graph.steps.iter().position(|step| step.id == step_id)
                        }) else {
                            return;
                        };
                        if this.selected != index {
                            // The timeout draft input is refilled for the new
                            // step, so an unparseable timeout draft on the old
                            // step no longer has a field holding it.
                            this.field_issues
                                .retain(|issue| issue.code != super::TIMEOUT_DRAFT_CODE);
                        }
                        this.selected = index;
                        this.focused_edge = None;
                        this.error = None;
                        this.refill_fields(window, cx);
                        cx.notify();
                    }))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(6.))
                            .child(icon(
                                crate::ui::run::kind_icon(Some(node.kind)),
                                px(theme::icon_tiny()),
                                theme::text_muted(),
                            ))
                            .child(
                                div()
                                    .min_w_0()
                                    .truncate()
                                    .text_size(px(theme::font_label()))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(if enabled {
                                        theme::text()
                                    } else {
                                        theme::text_muted()
                                    })
                                    .child(node.id.clone()),
                            ),
                    );
            if let Some(state) = state {
                let state_selector = format!("{selector}-state");
                card = card.child(
                    div()
                        .id(SharedString::from(state_selector.clone()))
                        .debug_selector(move || state_selector.clone())
                        .role(gpui::Role::Status)
                        .aria_label(format!("{}: {}", node.id, state.label()))
                        .test_support()
                        .text_size(px(theme::font_micro()))
                        .text_color(crate::ui::run::state_color_public(state))
                        .child(state.label()),
                );
            } else {
                card = card.child(
                    div()
                        .text_size(px(theme::font_micro()))
                        .text_color(theme::text_muted())
                        .child(node.meta()),
                );
            }
            if is_selected {
                card = card.child(
                    div()
                        .debug_selector(move || mark.clone())
                        .absolute()
                        .top_0()
                        .bottom_0()
                        .left_0()
                        .w(px(theme::ROW_MARK))
                        .rounded_l(px(8.))
                        .bg(theme::accent()),
                );
            }
            stage = stage.child(card);
        }
        stage.into_any_element()
    }

    /// The editable editor: a page-level bar above the graph column and the
    /// selected step's fields.
    fn render_editor(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        if self.read_only {
            return self.render_read_only(cx);
        }
        let page_bar = self.render_page_bar(cx);
        let pin_banner = self.render_pin_banner(cx);
        div()
            .id("flow-workflow")
            .debug_selector(|| "flow-workflow".into())
            .flex()
            .flex_col()
            .flex_1()
            .min_w_0()
            .h_full()
            .min_h_0()
            .bg(theme::surface())
            .child(page_bar)
            .when_some(pin_banner, |frame, banner| frame.child(banner))
            .child(self.render_editor_frame(window, cx))
            .into_any_element()
    }

    /// The editor's two-column body, without the page-level save bar.
    fn render_editor_frame(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let Some(step) = self.step().cloned() else {
            return div()
                .flex()
                .flex_row()
                .flex_1()
                .min_w_0()
                .min_h_0()
                .bg(theme::surface())
                .child(self.render_list(&self.facts(), cx))
                .child(
                    div()
                        .id("flow-workflow-inspector")
                        .debug_selector(|| "flow-workflow-inspector".into())
                        .flex()
                        .flex_col()
                        .flex_1()
                        .min_w(px(theme::scaled(INSPECTOR_MIN_WIDTH)))
                        .bg(theme::panel())
                        .child(if self.repair.is_some() {
                            self.render_repair(window, cx)
                        } else {
                            match self.error.clone() {
                                // A file that would not parse: say so, and never
                                // the "add a step" invitation — that one leads to a
                                // save that would overwrite the file.
                                Some(error) if self.graph.is_none() => {
                                    // A broken file keeps the editor's unreadable
                                    // state; a repository with no single flow to
                                    // open gets its own honest state. Neither
                                    // offers a working graph to save over.
                                    let selector = if self.flow.is_some() {
                                        "flow-workflow-unreadable"
                                    } else {
                                        "flow-workflow-unavailable"
                                    };
                                    let title = match self.flow_identity() {
                                        Some(identity) => {
                                            format!("flow `{identity}` could not be opened")
                                        }
                                        None if self.flow.is_some() => {
                                            "The flow file could not be opened".to_owned()
                                        }
                                        None => "No flow selected".to_owned(),
                                    };
                                    div()
                                        .debug_selector(move || selector.into())
                                        .flex()
                                        .flex_col()
                                        .gap(px(10.))
                                        .px(px(theme::scaled(shell::DETAIL_PADDING)))
                                        .py(px(24.))
                                        .child(
                                            div()
                                                .text_size(px(theme::font_screen_title()))
                                                .font_weight(FontWeight::SEMIBOLD)
                                                .text_color(theme::text())
                                                .child(title),
                                        )
                                        .child(
                                            div()
                                                .font_family(theme::code_font())
                                                .text_size(px(theme::font_mono_meta()))
                                                .text_color(theme::DANGER)
                                                .child(error.clone()),
                                        )
                                        .into_any_element()
                                }
                                _ => empty_state(
                                    "icons/icon-flow.svg",
                                    "No steps",
                                    "Add a step to give the repository's runs something to do.",
                                ),
                            }
                        }),
                )
                .into_any_element();
        };
        let fields = self.ensure_fields(window, cx);
        self.ensure_graph_fields(window, cx);
        let path = self
            .path()
            .map(|path| store::display_path(&path))
            .unwrap_or_else(|| "workflow.toml".to_owned());
        // The person can tell which flow and file they are editing: the
        // engine-resolved slot, identity and revision share the file line so
        // the inspector's form still starts at the same height.
        let flow_header = self.flow.as_ref().map(|flow| {
            let identity = self.flow_identity().unwrap_or_default();
            let slot = if flow.is_legacy() {
                "legacy flow"
            } else {
                "named flow"
            };
            let revision = self.graph.as_ref().map(|graph| graph.revision).unwrap_or(0);
            format!("{slot} {identity} · revision {revision}")
        });

        let mut actions = div().flex_shrink_0().flex().items_center().gap(px(6.));
        actions = actions
            .child(icon_action(
                "flow-workflow-up",
                "Move the step up among its siblings",
                "icons/icon-arrow-up.svg",
                self.can_move(-1),
                cx.listener(|this, _, _, cx| this.move_step(-1, cx)),
            ))
            .child(icon_action(
                "flow-workflow-down",
                "Move the step down among its siblings",
                "icons/icon-arrow-down.svg",
                self.can_move(1),
                cx.listener(|this, _, _, cx| this.move_step(1, cx)),
            ));
        let save_enabled = self.can_save() && !self.save_in_flight();
        actions = actions
            .child(
                div()
                    .id(SharedString::from("flow-workflow-save"))
                    .debug_selector(move || "flow-workflow-save".to_owned())
                    .child(controls::button(
                        "flow-workflow-save-button",
                        "Save",
                        BtnKind::Primary(theme::on_accent()),
                        theme::accent(),
                        theme::font_control(),
                        save_enabled,
                        cx.listener(|this, _, _, cx| this.save(cx)),
                    ))
                    .into_any_element(),
            )
            .child(icon_action(
                "flow-workflow-remove",
                "Remove the step",
                "icons/icon-trash.svg",
                true,
                cx.listener(|this, _, _, cx| this.remove_step(cx)),
            ));

        let mut head = div()
            .flex_shrink_0()
            .flex()
            .flex_col()
            .gap(px(6.))
            .px(px(theme::scaled(shell::DETAIL_PADDING)))
            .pt(px(16.))
            .pb(px(12.))
            .border_b_1()
            .border_color(theme::hairline())
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(10.))
                    .child(icon(
                        kind_glyph(step.kind),
                        px(theme::icon_medium()),
                        theme::text_muted(),
                    ))
                    // The page head above already carries the one page-sized
                    // title (the flow's name), so the selected step is a
                    // section heading of the inspector at the detail-subject
                    // step, not a second page title.
                    .child({
                        let step_name = if step.id.trim().is_empty() {
                            "A step with no id".to_owned()
                        } else {
                            step.id.clone()
                        };
                        div()
                            .id("flow-workflow-step-title")
                            .debug_selector(|| "flow-workflow-step-title".into())
                            .role(gpui::Role::Heading)
                            .aria_label(step_name.clone())
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_size(px(theme::font_heading()))
                            .font_weight(FontWeight::SEMIBOLD)
                            .line_height(relative(1.3))
                            .text_color(theme::text())
                            .child(step_name)
                    })
                    .child(actions),
            )
            .child(
                // The path is its own line, truncated: a deep checkout made
                // the one flex row wider than the inspector and pushed the
                // sentence off the right edge. The sentence follows under it,
                // so neither has to shrink to an unreadable measure.
                div()
                    .debug_selector(|| "flow-workflow-path".into())
                    .flex()
                    .flex_col()
                    .gap(px(2.))
                    .min_w_0()
                    .text_size(px(theme::font_sub()))
                    .text_color(theme::text_muted())
                    .child(
                        div()
                            .id("flow-workflow-path-line")
                            .w_full()
                            .min_w_0()
                            .flex()
                            .items_center()
                            .gap(px(8.))
                            .tooltip(tooltip_text(path.clone()))
                            .children(flow_header.map(|label| {
                                div()
                                    .debug_selector(|| "flow-workflow-flow".into())
                                    .flex_shrink_0()
                                    .text_size(px(theme::font_sub()))
                                    .text_color(theme::text_dim())
                                    .child(label)
                            }))
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .truncate()
                                    .font_family(theme::code_font())
                                    .child(path),
                            ),
                    )
                    .child(div().min_w_0().whitespace_normal().child(
                        "a save appends a revision; a run keeps the revision it started on",
                    )),
            );
        if self.dirty || self.has_field_draft() {
            head = head.child(
                div()
                    .debug_selector(|| "flow-workflow-dirty".into())
                    .font_family(theme::code_font())
                    .text_size(px(theme::font_mono_meta()))
                    .text_color(theme::text_muted())
                    .child(format!(
                        "unsaved · revision {} in the file · commit before a merge",
                        self.graph.as_ref().map(|graph| graph.revision).unwrap_or(0),
                    )),
            );
        }

        let mut body = div().flex().flex_col().gap(px(12.));
        if self.loaded.is_none() {
            let missing = if self.broken_repair.is_some() {
                "This repository flow was unreadable when it was opened. The repaired graph \
                 below is unsaved work; Save writes it over the broken file as the next revision."
                    .to_owned()
            } else {
                if self.run.is_some() {
                    "This run has no workflow.toml pin yet: Save writes the shape below as the \
                     first revision."
                        .to_owned()
                } else {
                    "This flow has no file yet: Save writes the shape below as its first \
                     revision."
                        .to_owned()
                }
            };
            body = body.child(
                div()
                    .debug_selector(|| "flow-workflow-missing".into())
                    .text_size(px(theme::font_sub()))
                    .text_color(theme::text_muted())
                    .child(missing),
            );
        }
        let issues = self.validation_issues();
        if !issues.is_empty() {
            body = body.child(self.validation_panel(&issues, cx));
        }
        let step_issues = validate::for_step(&issues, &step.id);
        if !step_issues.is_empty() {
            body = body.child(self.step_issues_panel(&step.id, &step_issues, cx));
        }
        body = body.child(self.kind_row(&step, cx));
        // A disabled step stays in the graph and never runs; its dependents
        // inherit its own dependencies, so switching it off closes the pipeline
        // over it instead of breaking it.
        body = body.child(
            kit::switch_row(
                "flow-step-enabled",
                "Enabled",
                "flow-step-enabled",
                step.enabled,
                false,
                {
                    let sheet = cx.entity();
                    move |checked: &bool, _window, cx| {
                        let checked = *checked;
                        sheet.update(cx, |this, cx| {
                            this.set_step_enabled(checked, cx);
                        });
                    }
                },
            )
            .into_any_element(),
        );
        // `per_task` runs one session per task in its own worktree. Merge is
        // always per task by schema and summary/cleanup are never per task, so
        // the switch only appears where toggling it is a real choice.
        if !matches!(
            step.kind,
            StepKind::Summary | StepKind::Cleanup | StepKind::Merge
        ) {
            body = body.child(
                kit::switch_row_with_desc(
                    "flow-step-per-task",
                    "Per task",
                    "flow-step-per-task",
                    "Runs once per task in its own worktree; off runs once for the run",
                    step.per_task,
                    false,
                    {
                        let sheet = cx.entity();
                        move |checked: &bool, _window, cx| {
                            let checked = *checked;
                            sheet.update(cx, |this, cx| {
                                this.edit_step(cx, |step| step.per_task = checked);
                            });
                        }
                    },
                )
                .into_any_element(),
            );
        }
        let mut rows: Vec<(&'static str, &'static str, Option<Entity<InputState>>)> =
            vec![("Id", "id", fields.as_ref().map(|fields| fields.id.clone()))];
        if step.kind == StepKind::Harness {
            rows.push((
                "Skill",
                "skill",
                fields.as_ref().map(|fields| fields.skill.clone()),
            ));
        }
        for (label, key, input) in rows {
            body = body.child(self.field_row(label, key, input, window, cx));
        }
        // A question step declares what it asks (ADR-0034): its shape and, for
        // select/multi, the options a person may choose between.
        if step.kind == StepKind::Question {
            body = body.child(self.ask_row(&step, window, cx));
            body = body.child(self.options_section(&step, window, cx));
        }
        // What the step runs on is picked from the door's catalog rather than
        // typed, and the three cascade: an effort belongs to a model, and a
        // model to a harness, so a name that nothing publishes would be a run
        // that blocks at dispatch instead of a graph that saves.
        if step.kind == StepKind::Harness {
            for field in CATALOG_FIELDS {
                body = body.child(self.catalog_row(field, &step, window, cx));
            }
            // Per-step MCP switch: Warp Agent disconnects the workspace's MCP
            // servers for this step's session and reconnects them after it.
            body = body.child(
                kit::switch_row(
                    "flow-step-disable-mcp",
                    "Disable MCP",
                    "flow-step-disable-mcp",
                    step.disable_mcp,
                    false,
                    {
                        let sheet = cx.entity();
                        move |checked: &bool, _window, cx| {
                            let checked = *checked;
                            sheet.update(cx, |this, cx| {
                                this.edit_step(cx, |step| step.disable_mcp = checked);
                                cx.notify();
                            });
                        }
                    },
                )
                .into_any_element(),
            );
            if step.harness.as_deref() == Some("dsh") {
                body = body.child(
                    div()
                        .debug_selector(|| "flow-step-disable-mcp-dsh-note".into())
                        .text_size(px(theme::font_row_meta()))
                        .line_height(relative(1.4))
                        .text_color(if step.disable_mcp {
                            theme::DANGER
                        } else {
                            theme::text_muted()
                        })
                        .child("DSH cannot switch MCP servers off at runtime; Disable MCP on a DSH step fails closed before any session starts."),
                );
            }
        }
        let mut rows: Vec<(&'static str, &'static str, Option<Entity<InputState>>)> = Vec::new();
        if step.kind == StepKind::Gate {
            rows.push((
                "Command",
                "command",
                fields.as_ref().map(|fields| fields.command.clone()),
            ));
            rows.push((
                "Windows command",
                "command-windows",
                fields.as_ref().map(|fields| fields.command_windows.clone()),
            ));
            rows.push((
                "Folder",
                "cwd",
                fields.as_ref().map(|fields| fields.cwd.clone()),
            ));
            rows.push((
                "Timeout, seconds",
                "timeout",
                fields.as_ref().map(|fields| fields.timeout.clone()),
            ));
        }
        rows.push((
            "Produces",
            "produces",
            fields.as_ref().map(|fields| fields.produces.clone()),
        ));
        // What a conflicted merge hands the branch to (ADR-0020): the named
        // step is declared after the merge and runs inside its turn.
        if step.kind == StepKind::Merge {
            body = body.child(self.merge_mode_row(&step, cx));
            body = body.child(self.merge_push_row(&step, cx));
            rows.push((
                "On conflict",
                "on-conflict",
                fields.as_ref().map(|fields| fields.on_conflict.clone()),
            ));
            rows.push((
                "On gate failure",
                "on-gate-failed",
                fields.as_ref().map(|fields| fields.on_gate_failed.clone()),
            ));
        }
        for (label, key, input) in rows {
            body = body.child(self.field_row(label, key, input, window, cx));
        }
        // A step's place is its dependencies (ADR-0018), so they are picked
        // from the graph's own steps rather than typed: a mistyped id is a
        // graph the engine refuses, and the fix is a name a person cannot see.
        body = body.child(self.dependency_row(&step, cx));
        // A rework edge is the one loop the graph allows (ADR-0016): it is not
        // a dependency, so it lives beside them and never in the list's shape.
        // Its target is a step this one waits for, and the budget says how many
        // times the run may walk back before the step fails.
        body = body.child(self.edges_row(&step, cx));
        body = body.child(self.graph_settings_section(window, cx));
        body = body.child(self.isolation_section(window, cx));
        if let Some(error) = &self.error {
            body = body.child(
                div()
                    .debug_selector(|| "flow-workflow-error".into())
                    .font_family(theme::code_font())
                    .text_size(px(theme::font_mono_meta()))
                    .text_color(theme::DANGER)
                    .child(error.clone()),
            );
        }
        if let Some(notice) = &self.notice {
            body = body.child(
                div()
                    .id("flow-workflow-notice")
                    .debug_selector(|| "flow-workflow-notice".into())
                    .role(gpui::Role::Status)
                    .aria_label(notice.clone())
                    .text_size(px(theme::font_sub()))
                    .line_height(relative(1.45))
                    .text_color(theme::text_dim())
                    .whitespace_normal()
                    .child(notice.clone()),
            );
        }
        if let Some(warning) = &self.save_warning {
            body = body.child(
                div()
                    .id("flow-workflow-warning")
                    .debug_selector(|| "flow-workflow-warning".into())
                    .role(gpui::Role::Alert)
                    .aria_label(warning.clone())
                    .text_size(px(theme::font_sub()))
                    .line_height(relative(1.45))
                    .text_color(theme::WARN)
                    .whitespace_normal()
                    .child(warning.clone()),
            );
        }
        if let Some(status) = &self.status {
            body = body.child(
                div()
                    .debug_selector(|| "flow-workflow-status".into())
                    .font_family(theme::code_font())
                    .text_size(px(theme::font_mono_meta()))
                    .text_color(theme::ADD)
                    .child(status.clone()),
            );
        }
        body = body.child(self.render_revisions(cx));

        // the open catalog list is a child of the pane, not of the form: it has
        // to paint over the scroller and be able to reach past the pane's edge
        let panel = self.select_panel(cx);

        div()
            .flex()
            .flex_row()
            .flex_1()
            .min_w_0()
            .min_h_0()
            .bg(theme::surface())
            .child(self.render_list(&self.facts(), cx))
            .child(
                div()
                    .id("flow-workflow-inspector")
                    .debug_selector(|| "flow-workflow-inspector".into())
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_w(px(theme::scaled(INSPECTOR_MIN_WIDTH)))
                    .h_full()
                    .min_h_0()
                    .relative()
                    .bg(theme::panel())
                    .child(head)
                    .child(
                        div()
                            .id("flow-workflow-body")
                            .debug_selector(|| "flow-workflow-body".into())
                            .flex()
                            .flex_col()
                            .flex_1()
                            .min_h_0()
                            .overflow_y_scroll()
                            .px(px(theme::scaled(shell::DETAIL_PADDING)))
                            .py(px(20.))
                            .child(
                                div()
                                    .w_full()
                                    .min_w_0()
                                    .max_w(px(shell::READING_WIDTH))
                                    .flex()
                                    .flex_col()
                                    .gap(px(12.))
                                    .child(body),
                            ),
                    )
                    .children(panel),
            )
            .into_any_element()
    }

    /// The page-level save row: a persistent unsaved indicator, the `Ctrl+S`
    /// hint, Discard (back to the last saved graph) and Save.
    fn render_page_bar(&self, cx: &mut Context<Self>) -> AnyElement {
        let saving = self.save_in_flight();
        let unsaved = self.has_unsaved_edits();
        let status = if saving {
            "Saving…"
        } else if unsaved {
            "Unsaved changes"
        } else {
            "All changes saved"
        };
        let can_save = self.can_save() && !saving;
        let can_discard = unsaved && !saving;
        let can_undo = !self.undo_stack.is_empty() && !saving && !self.read_only;
        let undo = div()
            .id("flow-workflow-page-undo")
            .debug_selector(|| "flow-workflow-page-undo".into())
            .child(controls::button(
                "flow-workflow-page-undo-button",
                "Undo",
                BtnKind::Chip,
                theme::accent(),
                theme::font_control(),
                can_undo,
                cx.listener(|this, _, _, cx| this.undo(cx)),
            ))
            .into_any_element();
        let discard = div()
            .id("flow-workflow-page-discard")
            .debug_selector(|| "flow-workflow-page-discard".into())
            .child(controls::button(
                "flow-workflow-page-discard-button",
                "Discard",
                BtnKind::Chip,
                theme::accent(),
                theme::font_control(),
                can_discard,
                cx.listener(|this, _, _, cx| {
                    this.discard_changes(cx);
                }),
            ))
            .into_any_element();
        div()
            .id("flow-workflow-page-bar")
            .debug_selector(|| "flow-workflow-page-bar".into())
            .flex_shrink_0()
            .flex()
            .items_center()
            .gap(px(8.))
            .w_full()
            .min_w_0()
            .px(px(theme::scaled(shell::DETAIL_PADDING)))
            .py(px(6.))
            .border_b_1()
            .border_color(theme::hairline())
            .bg(theme::panel())
            .child(
                div()
                    .id("flow-workflow-page-status")
                    .debug_selector(|| "flow-workflow-page-status".into())
                    .role(gpui::Role::Status)
                    .aria_label(status)
                    .text_size(px(theme::font_sub()))
                    .text_color(if unsaved {
                        theme::WARN
                    } else {
                        theme::text_muted()
                    })
                    .child(status),
            )
            .child(
                div()
                    .debug_selector(|| "flow-workflow-page-hint".into())
                    .font_family(theme::code_font())
                    .text_size(px(theme::font_mono_meta()))
                    .text_color(theme::text_muted())
                    .child("Ctrl+S"),
            )
            .child(div().flex_1())
            .child(undo)
            .child(discard)
            .child(
                div()
                    .id(SharedString::from("flow-workflow-page-save"))
                    .debug_selector(move || "flow-workflow-page-save".to_owned())
                    .child(controls::button(
                        "flow-workflow-page-save-button",
                        "Save",
                        BtnKind::Primary(theme::on_accent()),
                        theme::accent(),
                        theme::font_control(),
                        can_save,
                        cx.listener(|this, _, _, cx| this.save_from_shortcut(cx)),
                    ))
                    .into_any_element(),
            )
            .into_any_element()
    }

    /// The read-only reading: the run's revision, its steps, and one step's
    /// values with a note that says where the template is edited.
    fn render_read_only(&self, cx: &mut Context<Self>) -> AnyElement {
        let facts = self.facts();
        let selected = facts.get(self.selected);
        let graph = self.graph.as_ref();
        let recorded = self.recorded_revision();
        // A revision is missing when the folder has no workflow at all, or when
        // the file on disk is older than the one `run.md` names. A run that
        // started on an older revision is not missing anything: it is older.
        let missing = match (graph, recorded) {
            (None, Some(recorded)) => Some(recorded),
            (Some(graph), Some(recorded)) if recorded > graph.revision => Some(recorded),
            _ => None,
        };

        let mut head = div()
            .flex_shrink_0()
            .flex()
            .flex_col()
            .gap(px(6.))
            .px(px(theme::scaled(shell::DETAIL_PADDING)))
            .pt(px(16.))
            .pb(px(12.))
            .border_b_1()
            .border_color(theme::hairline());
        if let Some(step) = selected {
            head = head.child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(10.))
                    .child(icon(
                        kind_glyph(step.kind),
                        px(theme::icon_medium()),
                        theme::text_muted(),
                    ))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_size(px(theme::font_screen_title()))
                            .font_weight(FontWeight::SEMIBOLD)
                            .line_height(relative(1.3))
                            .text_color(theme::text())
                            .child(step.id.clone()),
                    )
                    .child(match (missing, step.state) {
                        (Some(_), _) => quiet_word("missing"),
                        (None, Some(state)) => state_pill(state, &step.id),
                        (None, None) => quiet_word("not run yet"),
                    }),
            );
        } else {
            head = head.child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(10.))
                    .child(icon(
                        "icons/icon-flow.svg",
                        px(theme::icon_medium()),
                        theme::text_muted(),
                    ))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_size(px(theme::font_screen_title()))
                            .font_weight(FontWeight::SEMIBOLD)
                            .line_height(relative(1.3))
                            .text_color(theme::text())
                            .child("No steps"),
                    ),
            );
        }
        head = head.child(
            div()
                .text_size(px(theme::font_sub()))
                .text_color(theme::text_muted())
                .child(
                    "The revision this run uses. A save in the repository appends a new one; \
                     this run keeps its own.",
                ),
        );

        let mut body = div().flex().flex_col().gap(px(16.));
        match (graph, &selected) {
            (Some(graph), Some(step)) => {
                body = body.child(self.render_step_card(graph, step, cx));
                if let Some(recorded) = recorded.filter(|recorded| *recorded < graph.revision) {
                    body = body.child(
                        div()
                            .debug_selector(|| "flow-run-workflow-older".into())
                            .text_size(px(theme::font_sub()))
                            .text_color(theme::text_dim())
                            .child(format!(
                                "Revision {recorded} is older than the file's revision {}. A run \
                                 keeps the revision it started on.",
                                graph.revision
                            )),
                    );
                }
            }
            (None, _) if missing.is_some() => {
                body = body.child(
                    div()
                        .text_size(px(theme::font_sub()))
                        .text_color(theme::text_dim())
                        .child(
                            "The steps below are the ones this run recorded; the file that named \
                             them is no longer in the folder.",
                        ),
                );
            }
            _ => {}
        }
        if facts.is_empty() {
            body = body.child(empty_state(
                "icons/icon-flow.svg",
                "No steps",
                "This run has no flow to read.",
            ));
        }
        body = body.child(self.render_read_only_note(missing));

        div()
            .id("flow-run-workflow")
            .debug_selector(|| "flow-run-workflow".into())
            .flex()
            .flex_row()
            .flex_1()
            .min_w_0()
            .h_full()
            .min_h_0()
            .bg(theme::surface())
            .child(self.render_list(&facts, cx))
            .child(
                div()
                    .id("flow-workflow-inspector")
                    .debug_selector(|| "flow-workflow-inspector".into())
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_w(px(theme::scaled(INSPECTOR_MIN_WIDTH)))
                    .h_full()
                    .min_h_0()
                    .bg(theme::panel())
                    .child(head)
                    .child(
                        div()
                            .id("flow-workflow-body")
                            .debug_selector(|| "flow-workflow-body".into())
                            .flex()
                            .flex_col()
                            .flex_1()
                            .min_h_0()
                            .overflow_y_scroll()
                            .px(px(theme::scaled(shell::DETAIL_PADDING)))
                            .py(px(20.))
                            .child(
                                div()
                                    .w_full()
                                    .min_w_0()
                                    .max_w(px(shell::READING_WIDTH))
                                    .flex()
                                    .flex_col()
                                    .gap(px(16.))
                                    .child(body),
                            ),
                    ),
            )
            .into_any_element()
    }

    /// The selected step as values: what the run reads, with no field.
    fn render_step_card(
        &self,
        graph: &Workflow,
        step: &StepFacts,
        _cx: &mut Context<Self>,
    ) -> AnyElement {
        let name = if graph.name.is_empty() {
            "workflow.toml".to_owned()
        } else {
            format!("workflow.toml@{}", graph.revision)
        };
        let mut card = div()
            .id("flow-run-workflow-step")
            .debug_selector(|| "flow-run-workflow-step".into())
            .flex()
            .flex_col()
            .rounded(px(8.))
            .border_1()
            .border_color(theme::hairline())
            .bg(theme::surface())
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .h(px(theme::scaled(CARD_HEAD_HEIGHT)))
                    .px(px(16.))
                    .border_b_1()
                    .border_color(theme::border_light())
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_size(px(theme::font_heading()))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(theme::text())
                            .child("Step"),
                    )
                    .child(
                        div()
                            .font_family(theme::code_font())
                            .text_size(px(theme::font_mono_meta()))
                            .text_color(theme::text_muted())
                            .child(name),
                    ),
            );
        let runs = if step.per_task {
            "once per task"
        } else {
            "once, at the start"
        };
        // Three states in the reading too: the file's order, nothing, or names.
        let depends = match &step.depends_on {
            None => Some("every step above it".to_owned()),
            Some(named) if named.is_empty() => Some("nothing: it starts with the run".to_owned()),
            Some(named) => Some(named.join(", ")),
        };
        let mut rows: Vec<(&str, AnyElement)> = vec![
            ("Kind", value_word(kind_word(step.kind))),
            ("Produces", mono_or_dash(step.produces.as_deref())),
            ("Runs", value_word(runs)),
            ("Depends on", mono_or_dash(depends.as_deref())),
        ];
        if !step.enabled {
            rows.insert(0, ("Enabled", value_word("no")));
        }
        if step.kind == StepKind::Harness {
            rows.insert(1, ("Skill", mono_or_dash(step.skill.as_deref())));
            // What the step asked to run on, from the graph rather than the
            // row's summary: the reading shows the revision this run carries,
            // and a step that named a harness is worth seeing as it was written.
            if let Some(real) = graph.step(&step.id) {
                rows.insert(2, ("Harness", mono_or_dash(real.harness.as_deref())));
                rows.insert(3, ("Agent", mono_or_dash(real.agent.as_deref())));
                rows.insert(4, ("Model", mono_or_dash(real.model.as_deref())));
                rows.insert(5, ("Effort", mono_or_dash(real.effort.as_deref())));
            }
        }
        if step.kind == StepKind::Gate {
            rows.insert(1, ("Command", mono_or_dash(step.command.as_deref())));
            // The gate's own folder and timeout, from the graph rather than the
            // row's summary: the read-only tab shows the revision this run
            // reads, and a gate that measures the wrong tree is worth seeing.
            if let Some(real) = graph.step(&step.id) {
                rows.insert(2, ("Folder", mono_or_dash(real.cwd.as_deref())));
                let timeout = real.timeout_secs.map(|secs| format!("{secs}s"));
                rows.insert(3, ("Timeout", mono_or_dash(timeout.as_deref())));
            }
        }
        if step.kind == StepKind::Question
            && let Some(real) = graph.step(&step.id)
        {
            let ask = real
                .ask
                .clone()
                .unwrap_or_else(|| DEFAULT_QUESTION_ASK.to_owned());
            rows.insert(1, ("Ask", value_word(&ask)));
            if let Some(options) = &real.options {
                rows.insert(2, ("Options", mono_or_dash(Some(&options.join(", ")))));
            }
        }
        for (label, value) in rows {
            card = card.child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(12.))
                    .min_h(px(theme::scaled(VALUE_ROW_HEIGHT)))
                    .px(px(16.))
                    .border_t_1()
                    .border_color(theme::border_light())
                    .child(
                        div()
                            .flex_shrink_0()
                            .w(px(theme::scaled(LABEL_WIDTH)))
                            .text_size(px(theme::font_label()))
                            .text_color(theme::text_dim())
                            .child(label.to_owned()),
                    )
                    .child(div().flex_1().min_w_0().child(value)),
            );
        }
        card.into_any_element()
    }

    /// The lock note: where the template is edited, and what happened to the
    /// revision this run names.
    fn render_read_only_note(&self, missing: Option<u32>) -> AnyElement {
        let text = match missing {
            Some(revision) => format!(
                "This run names revision {revision}; the repository does not have it any more, so \
                 the run keeps the steps it recorded. A new template is edited in Repos › \
                 Workflow."
            ),
            None => "The repository's workflow is edited in Repos › Workflow, so a running run \
                     never reads a file that changes under it."
                .to_owned(),
        };
        div()
            .id("flow-run-workflow-note")
            .debug_selector(|| "flow-run-workflow-note".into())
            .flex()
            .items_start()
            .gap(px(8.))
            .rounded(px(6.))
            .bg(theme::well())
            .px(px(12.))
            .py(px(8.))
            .text_size(px(theme::font_sub()))
            .text_color(theme::text_dim())
            .child(icon(
                "icons/icon-lock.svg",
                px(theme::icon_small()),
                theme::text_muted(),
            ))
            .child(div().flex_1().min_w_0().child(text))
            .into_any_element()
    }

    /// The Revisions card: the loaded revision, then every one a save appended.
    /// Each row can be diffed against the working copy or restored into it as
    /// unsaved work; nothing rewrites a row or rewrites history.
    fn render_revisions(&self, cx: &mut Context<Self>) -> AnyElement {
        let mut card = div()
            .id("flow-workflow-revisions")
            .debug_selector(|| "flow-workflow-revisions".into())
            .flex()
            .flex_col()
            .mt(px(18.))
            .rounded(px(8.))
            .border_1()
            .border_color(theme::hairline())
            .bg(theme::surface())
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .h(px(theme::scaled(CARD_HEAD_HEIGHT)))
                    .px(px(16.))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_size(px(theme::font_heading()))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(theme::text())
                            .child("Revisions"),
                    )
                    .child(
                        div()
                            .text_size(px(theme::font_sub()))
                            .text_color(theme::text_dim())
                            .child("appended, never rewritten · this session"),
                    ),
            );
        let newest = self.revisions.len().saturating_sub(1);
        let diff_selected = self.diff_revision;
        for (index, revision) in self.revisions.iter().enumerate() {
            let selector = format!("flow-workflow-revision-{}", revision.number);
            let diff_selector = format!("flow-workflow-revision-diff-{}", revision.number);
            let restore_selector = format!("flow-workflow-revision-restore-{}", revision.number);
            card = card.child(
                div()
                    .id(SharedString::from(selector.clone()))
                    .debug_selector(move || selector.clone())
                    .flex()
                    .items_center()
                    .gap(px(10.))
                    .h(px(theme::scaled(REVISION_ROW_HEIGHT)))
                    .px(px(16.))
                    .border_t_1()
                    .border_color(theme::border_light())
                    .when(index == newest || diff_selected == Some(index), |row| {
                        row.bg(theme::raised())
                    })
                    .child(
                        div()
                            .flex_shrink_0()
                            .font_family(theme::code_font())
                            .text_size(px(theme::font_mono_meta()))
                            .text_color(theme::text())
                            .child(format!("revision {}", revision.number)),
                    )
                    .child(div().flex_1())
                    .child(
                        div()
                            .flex_shrink_0()
                            .text_size(px(theme::font_row_meta()))
                            .text_color(theme::text_dim())
                            .child(format!(
                                "{} {} · {}",
                                revision.steps,
                                if revision.steps == 1 { "step" } else { "steps" },
                                revision.who
                            )),
                    )
                    .child(
                        div()
                            .flex_shrink_0()
                            .w(px(64.))
                            .text_align(gpui::TextAlign::Right)
                            .font_family(theme::code_font())
                            .text_size(px(theme::font_mono_meta()))
                            .text_color(theme::text_muted())
                            .child(revision.at.clone()),
                    )
                    .child(step_chip(
                        diff_selector,
                        if diff_selected == Some(index) {
                            "Hide diff".to_owned()
                        } else {
                            "Diff".to_owned()
                        },
                        format!(
                            "Compare revision {} with the working copy; {}",
                            revision.number,
                            if diff_selected == Some(index) {
                                "already showing the diff"
                            } else {
                                "press to show it"
                            }
                        ),
                        diff_selected == Some(index),
                        cx.listener(move |this, _, _, cx| {
                            this.toggle_revision_diff(index, cx);
                        }),
                    ))
                    .child(step_chip(
                        restore_selector,
                        "Restore".to_owned(),
                        format!(
                            "Restore revision {} into the editor as unsaved changes; Save appends \
                             the next revision",
                            revision.number
                        ),
                        false,
                        cx.listener(move |this, _, _, cx| {
                            this.restore_revision(index, cx);
                        }),
                    )),
            );
        }
        if let (Some(index), Some((number, diff))) = (self.diff_revision, self.revision_diff()) {
            card = card.child(self.render_revision_diff(index, number, &diff, cx));
        }
        card.into_any_element()
    }

    /// The diff panel under the selected revision row: execution-affecting
    /// changes first, metadata-only ones after, against the working copy.
    fn render_revision_diff(
        &self,
        index: usize,
        number: u32,
        diff: &super::diff::WorkflowDiff,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let mut panel = div()
            .id("flow-workflow-revision-diff-panel")
            .debug_selector(|| "flow-workflow-revision-diff".into())
            .flex()
            .flex_col()
            .gap(px(6.))
            .p(px(12.))
            .border_t_1()
            .border_color(theme::border_light())
            .bg(theme::well())
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .font_family(theme::code_font())
                            .text_size(px(theme::font_mono_meta()))
                            .text_color(theme::text())
                            .child(format!("revision {number} → working copy")),
                    )
                    .child(step_chip(
                        format!("flow-workflow-revision-diff-restore-{number}"),
                        "Restore this revision".to_owned(),
                        format!("Restore revision {number} into the editor as unsaved changes"),
                        false,
                        cx.listener(move |this, _, _, cx| {
                            this.restore_revision(index, cx);
                        }),
                    )),
            );
        if diff.is_empty() {
            panel = panel.child(
                div()
                    .debug_selector(|| "flow-workflow-revision-diff-empty".into())
                    .text_size(px(theme::font_sub()))
                    .text_color(theme::text_dim())
                    .child(
                        "No differences: the working copy matches this revision in every field.",
                    ),
            );
        } else {
            panel = panel.child(diff_section(
                "flow-workflow-revision-diff-execution",
                "Execution-affecting",
                &diff.execution,
                "No execution-affecting differences.",
                "flow-workflow-revision-diff-exec",
                theme::text(),
            ));
            panel = panel.child(diff_section(
                "flow-workflow-revision-diff-metadata",
                "Metadata only",
                &diff.metadata,
                "No metadata-only differences.",
                "flow-workflow-revision-diff-meta",
                theme::text_dim(),
            ));
        }
        panel.into_any_element()
    }

    /// The live validation panel: every finding with its step, field, reason
    /// and fix hint. Blocking findings read in danger, warnings in warn.
    fn validation_panel(
        &self,
        issues: &[super::validate::Issue],
        _cx: &mut Context<Self>,
    ) -> AnyElement {
        let mut panel = div()
            .id("flow-workflow-validation")
            .debug_selector(|| "flow-workflow-validation".into())
            .role(gpui::Role::Alert)
            .aria_label(format!("{} validation findings", issues.len()))
            .flex()
            .flex_col()
            .gap(px(6.))
            .rounded(px(6.))
            .border_1()
            .border_color(theme::hairline())
            .bg(theme::well())
            .p(px(10.));
        let blocking = issues.iter().filter(|issue| issue.blocking).count();
        panel = panel.child(
            div()
                .text_size(px(theme::font_micro()))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(if blocking > 0 {
                    theme::DANGER
                } else {
                    theme::WARN
                })
                .child(format!(
                    "{} {} before saving{}",
                    issues.len(),
                    if issues.len() == 1 {
                        "finding"
                    } else {
                        "findings"
                    },
                    if blocking > 0 {
                        format!(" · {blocking} blocking")
                    } else {
                        String::new()
                    }
                )),
        );
        for (index, issue) in issues.iter().enumerate() {
            let selector = format!("flow-workflow-issue-{index}");
            panel = panel.child(
                div()
                    .id(SharedString::from(selector.clone()))
                    .debug_selector(move || selector.clone())
                    .flex()
                    .items_start()
                    .gap(px(6.))
                    .text_size(px(theme::font_sub()))
                    .line_height(relative(1.45))
                    .text_color(if issue.blocking {
                        theme::DANGER
                    } else {
                        theme::WARN
                    })
                    .whitespace_normal()
                    .child(issue.line()),
            );
        }
        panel.into_any_element()
    }

    /// The selected step's own findings, at the step level in the inspector.
    fn step_issues_panel(
        &self,
        step: &str,
        issues: &[&super::validate::Issue],
        _cx: &mut Context<Self>,
    ) -> AnyElement {
        let mut panel = div()
            .id("flow-workflow-step-issues")
            .debug_selector(|| "flow-workflow-step-issues".into())
            .role(gpui::Role::Alert)
            .aria_label(format!("Findings on step {step}"))
            .flex()
            .flex_col()
            .gap(px(4.))
            .rounded(px(6.))
            .border_1()
            .border_color(theme::hairline())
            .bg(theme::well())
            .p(px(8.))
            .child(
                div()
                    .text_size(px(theme::font_micro()))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(theme::DANGER)
                    .child(format!("Step `{step}` needs attention")),
            );
        for (index, issue) in issues.iter().enumerate() {
            let selector = format!("flow-workflow-step-issue-{index}");
            panel = panel.child(
                div()
                    .id(SharedString::from(selector.clone()))
                    .debug_selector(move || selector.clone())
                    .text_size(px(theme::font_sub()))
                    .text_color(if issue.blocking {
                        theme::DANGER
                    } else {
                        theme::WARN
                    })
                    .whitespace_normal()
                    .child(issue.line()),
            );
        }
        panel.into_any_element()
    }

    /// The pinned-run banner: what the run pinned, what the repository flow is
    /// now, and the diff split by execution consequence. The pinned copy stays
    /// untouched; Save writes the repository flow.
    fn render_pin_banner(&self, _cx: &mut Context<Self>) -> Option<AnyElement> {
        let (title, execution, metadata) = self.pin_banner()?;
        let mut banner = div()
            .id("flow-workflow-pin-banner")
            .debug_selector(|| "flow-workflow-pin-banner".into())
            .role(gpui::Role::Alert)
            .aria_label(title.clone())
            .flex_shrink_0()
            .flex()
            .flex_col()
            .gap(px(6.))
            .w_full()
            .min_w_0()
            .px(px(theme::scaled(shell::DETAIL_PADDING)))
            .py(px(10.))
            .border_b_1()
            .border_color(theme::hairline())
            .bg(theme::well())
            .child(
                div()
                    .debug_selector(|| "flow-workflow-pin-title".into())
                    .text_size(px(theme::font_sub()))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(theme::WARN)
                    .whitespace_normal()
                    .child(title),
            );
        if !execution.is_empty() || !metadata.is_empty() {
            let mut diffs = div()
                .id("flow-workflow-pin-diff")
                .debug_selector(|| "flow-workflow-pin-diff".into())
                .flex()
                .flex_col()
                .gap(px(6.));
            if !execution.is_empty() {
                diffs = diffs.child(diff_section(
                    "flow-workflow-pin-diff-execution",
                    "Execution-affecting",
                    &execution,
                    "Execution-affecting fields match.",
                    "flow-workflow-pin-exec",
                    theme::text(),
                ));
            }
            if !metadata.is_empty() {
                diffs = diffs.child(diff_section(
                    "flow-workflow-pin-diff-metadata",
                    "Metadata only",
                    &metadata,
                    "No metadata-only differences.",
                    "flow-workflow-pin-meta",
                    theme::text_dim(),
                ));
            }
            banner = banner.child(diffs);
        }
        Some(banner.into_any_element())
    }

    /// The raw TOML repair editor for a file that exists but does not parse.
    /// It shows the parse error with its location, keeps the textarea's text
    /// unsaved, and only **Parse & continue** takes a parsing graph into the
    /// normal editor; nothing here writes the file.
    fn render_repair(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let input = self.ensure_repair_input(window, cx);
        let live_error = self
            .repair
            .as_ref()
            .and_then(|repair| repair.live_error.clone())
            .or_else(|| self.repair.as_ref().and_then(|repair| repair.error.clone()));
        let live_summary = self
            .repair
            .as_ref()
            .and_then(|repair| repair.live_summary.clone());
        let original_error = self.repair.as_ref().and_then(|repair| repair.error.clone());
        let identity = self.flow_identity();
        let title = match identity {
            Some(identity) => format!("Repair flow `{identity}`"),
            None => "Repair the flow file".to_owned(),
        };
        let mut panel = div()
            .id("flow-workflow-unreadable")
            .debug_selector(|| "flow-workflow-unreadable".into())
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .gap(px(10.))
            .px(px(theme::scaled(shell::DETAIL_PADDING)))
            .py(px(20.))
            .child(
                div()
                    .text_size(px(theme::font_screen_title()))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(theme::text())
                    .child(title),
            )
            .child(
                div()
                    .text_size(px(theme::font_sub()))
                    .text_color(theme::text_dim())
                    .whitespace_normal()
                    .child(
                        "The file exists but does not parse. Fix the TOML below; nothing is \
                         written to disk until the text parses and you Save the resulting graph. \
                         The default menu is never offered over a broken file.",
                    ),
            );
        if let Some(error) = &original_error {
            panel = panel.child(
                div()
                    .debug_selector(|| "flow-workflow-repair-error".into())
                    .font_family(theme::code_font())
                    .text_size(px(theme::font_mono_meta()))
                    .text_color(theme::DANGER)
                    .whitespace_normal()
                    .child(format!("Parse error (with line and column):\n{error}")),
            );
        }
        if let Some(error) = live_error.as_ref().filter(|live| {
            original_error
                .as_ref()
                .is_none_or(|original| original != *live)
        }) {
            panel = panel.child(
                div()
                    .debug_selector(|| "flow-workflow-repair-live-error".into())
                    .font_family(theme::code_font())
                    .text_size(px(theme::font_mono_meta()))
                    .text_color(theme::DANGER)
                    .whitespace_normal()
                    .child(format!("Current text:\n{error}")),
            );
        }
        if let Some(summary) = &live_summary {
            panel = panel.child(
                div()
                    .debug_selector(|| "flow-workflow-repair-parses".into())
                    .text_size(px(theme::font_sub()))
                    .text_color(theme::ADD)
                    .whitespace_normal()
                    .child(summary.clone()),
            );
        }
        if let Some(input) = &input {
            panel = panel.child(
                div()
                    .debug_selector(|| "flow-workflow-repair-input".into())
                    .flex()
                    .flex_col()
                    .min_h(px(theme::scaled(320.)))
                    .child(field::mono_area(
                        "flow-workflow-repair-textarea",
                        input,
                        window,
                        cx,
                    )),
            );
        }
        panel = panel
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap(px(8.))
                    .child(action_link(
                        "flow-workflow-repair-parse",
                        "Parse & continue",
                        Some(
                            "Parse the TOML above; a graph that parses opens in the editor as \
                             unsaved work, and nothing is written yet.",
                        ),
                        cx.listener(|this, _, _, cx| this.parse_repair(cx)),
                    ))
                    .child(action_link(
                        "flow-workflow-repair-reload",
                        "Reload from disk",
                        Some("Read the file's current bytes again; edits above are replaced."),
                        cx.listener(|this, _, _, cx| this.reload_repair(cx)),
                    )),
            )
            .child(
                div()
                    .font_family(theme::code_font())
                    .text_size(px(theme::font_mono_meta()))
                    .text_color(theme::text_muted())
                    .child(format!(
                        "file: {}",
                        self.path()
                            .map(|path| store::display_path(&path))
                            .unwrap_or_else(|| "workflow.toml".to_owned())
                    )),
            );
        panel.into_any_element()
    }
}

/// One side of a diff panel: a heading and its lines (or the line that says
/// there are none). Shared by the pin banner and the revision diff.
fn diff_section(
    selector: &'static str,
    heading: &'static str,
    lines: &[String],
    empty: &'static str,
    line_prefix: &'static str,
    color: gpui::Rgba,
) -> AnyElement {
    let mut section = div()
        .id(selector)
        .debug_selector(move || selector.into())
        .flex()
        .flex_col()
        .gap(px(2.))
        .child(
            div()
                .text_size(px(theme::font_micro()))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(theme::text_muted())
                .child(heading),
        );
    if lines.is_empty() {
        section = section.child(
            div()
                .font_family(theme::code_font())
                .text_size(px(theme::font_mono_meta()))
                .text_color(theme::text_muted())
                .child(empty),
        );
    } else {
        for (index, line) in lines.iter().enumerate() {
            let selector = format!("{line_prefix}-{index}");
            section = section.child(
                div()
                    .id(SharedString::from(selector.clone()))
                    .debug_selector(move || selector.clone())
                    .font_family(theme::code_font())
                    .text_size(px(theme::font_mono_meta()))
                    .text_color(color)
                    .whitespace_normal()
                    .child(format!("• {line}")),
            );
        }
    }
    section.into_any_element()
}

impl Render for WorkflowScreen {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // the editor serves two owners: the repository's template (no run) and
        // a run's reading (read-only, a run)
        if self.run.is_none() && self.repo.is_none() {
            return placeholder("workflow");
        }
        if self.read_only {
            return self.render_read_only(cx);
        }
        // No early return for a missing graph: a repository's template that
        // would not parse has no working copy, and the editor is the one place
        // that can say so instead of a blank placeholder.
        self.render_editor(window, cx)
    }
}
