//! Read-only flow body: the flow's diagram, the selected step's complete
//! inspector and the Loops legend, with the flow's own facts under a divider
//! in the inspector.
//!
//! After the simplification pass this is no longer a routed page: repository
//! flow cards open the flow-scoped editor directly. The entity is the shared
//! read-only body for the Flow compose example preview via
//! [`FlowDetail::new_preview`] (prefix `flow-example-preview`), where the caller
//! supplies the `repo / flow` header and **Close** / **Use as example** actions.
//! The preview draws no screen chrome of its own and emits no events. The
//! legacy Detail mode (prefix `flow-flowdetail`) and [`FlowDetailEvent`] remain
//! as the shared body's test seam; no window routes to them. This module never
//! navigates, never edits and never reads the filesystem or git in render: it
//! renders the store's [`FlowView`] exactly as handed over.
//!
//! Stable debug selectors (`{prefix}` is `flow-flowdetail` or
//! `flow-example-preview`):
//!
//! - `{prefix}-page`, `{prefix}-header` (detail mode only), `{prefix}-back`,
//!   `{prefix}-title`, `{prefix}-meta`, `{prefix}-based-on` (only when a
//!   transient label was passed), `{prefix}-open-editor`
//! - `{prefix}-graph-head`, `{prefix}-graph-title`, `{prefix}-graph-hint`,
//!   `{prefix}-column`, `{prefix}-scroll`, `{prefix}-diagram`,
//!   `{prefix}-node-<step id>`, `{prefix}-selected-<step id>`
//! - `{prefix}-loops`, `{prefix}-loops-title`, `{prefix}-loops-empty`,
//!   `{prefix}-loop-<index>`
//! - `{prefix}-inspector`, `{prefix}-inspector-body`, `{prefix}-step-head`,
//!   `{prefix}-step-title`, `{prefix}-step-kind` (the `kind · step N of M`
//!   line), `{prefix}-section-<key>`, `{prefix}-section-heading-<key>`,
//!   `{prefix}-fact-<key>` (the step facts), `{prefix}-inspector-divider`,
//!   `{prefix}-flow-facts` and `{prefix}-fact-<key>` (the flow facts: `flow`,
//!   `repo`, `path`, `revision`, `size`)
//! - `{prefix}-error`, `{prefix}-error-title`, `{prefix}-error-path`,
//!   `{prefix}-error-message`, `{prefix}-empty`
//!
//! There are no edit, add, remove, move, enable/disable, save or delete
//! controls and no run state anywhere in this screen.

use std::path::PathBuf;

use gpui::prelude::*;
use gpui::{
    AnyElement, Context, EventEmitter, FontWeight, IntoElement, KeyDownEvent, Render, Role,
    ScrollHandle, SharedString, Window, div, point, px, relative,
};
use gpui_kit::TestSupportExt as _;
use warp_flow_core::flows::FlowRef;
use warp_flow_core::graph::{StepKind, Workflow};
use warpui_kit_core::{A11y as _, controls, icon, shell};

use crate::store::{FlowView, StepState};
use crate::theme;
use crate::ui::graph::{self, Layout, Node};

use super::flow_facts::{
    EdgeFact, Fact, StepReading, flow_facts, flow_size, loop_facts, relative_flow_path,
    step_reading,
};

/// The selector prefix of the routed Flow detail screen.
pub const DETAIL_PREFIX: &str = "flow-flowdetail";

/// The selector prefix of the Flow compose example preview.
pub const PREVIEW_PREFIX: &str = "flow-example-preview";

/// The diagram column's floor, matching the workflow editor's policy: enough
/// for one node beside a loop lane.
const DIAGRAM_MIN_WIDTH: f32 = 360.;

/// The share of the pane the diagram column may take before the picture
/// scrolls sideways instead of squeezing the inspector below a readable width.
const DIAGRAM_MAX_SHARE: f32 = 0.68;

/// The inspector's readable minimum, matching the workflow editor.
/// The inspector's window-pixel minimum (a design layout measure, not a
/// text-scaled type size): the inspector grows from here and its fact rows
/// wrap, so a large desktop text scale never pushes it out of the window.
const INSPECTOR_MIN_WIDTH: f32 = 356.;

/// The label column of a fact row in the inspector.
const LABEL_WIDTH: f32 = 96.;

/// The side of the kind glyph's tile in the step header.
const STEP_ICON_TILE: f32 = 28.;

/// Which chrome the entity draws: the routed detail screen or the compose
/// preview body.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FlowDetailMode {
    /// The full read-only screen: the identity header and Back/Open actions
    /// above the same body the preview shows (including the inspector's flow
    /// facts).
    Detail,
    /// The shared body only, for a caller-supplied preview header/actions.
    Preview,
}

/// What the detail asks the integration to do; the entity never routes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FlowDetailEvent {
    /// **Back to flows**: restore the repository's flow view/history.
    Back,
    /// **Open in flow editor**: route to the flow-scoped editor for this
    /// exact flow slot. `flow` is the engine's slot identity (the legacy slot
    /// or the named id) and `path` is the file the store read.
    OpenInEditor {
        repo: String,
        flow: Option<FlowRef>,
        path: PathBuf,
    },
}

/// The read-only Flow detail entity; also the reusable example preview.
pub struct FlowDetail {
    /// The repository's display name, from the store's `RepoView::name`.
    repo: String,
    /// The store's summary: path, revision, parsed graph and problem.
    flow: FlowView,
    /// The selected step's id rather than its index, so a refresh that
    /// reorders steps keeps the selection on the same step.
    selected: Option<String>,
    /// A transient `from <based_on>` label supplied by the caller (the design
    /// shows it only when a flow was just drafted from an example). It is
    /// never persisted and is not a flow-file fact.
    based_on: Option<String>,
    /// The diagram scroller. Its offset survives an unchanged data refresh.
    scroll: ScrollHandle,
    /// The caller-supplied selector prefix, without a trailing dash.
    prefix: String,
    /// Whether the screen header/actions are drawn.
    mode: FlowDetailMode,
}

impl FlowDetail {
    /// Build the routed Flow detail screen with the `flow-flowdetail-*`
    /// selectors.
    pub fn new(repo_name: impl Into<String>, flow: FlowView) -> Self {
        Self::new_with_prefix(repo_name, flow, DETAIL_PREFIX, FlowDetailMode::Detail)
    }

    /// Build the read-only example preview body with the
    /// `flow-example-preview-*` selectors and no header/actions.
    pub fn new_preview(repo_name: impl Into<String>, flow: FlowView) -> Self {
        Self::new_with_prefix(repo_name, flow, PREVIEW_PREFIX, FlowDetailMode::Preview)
    }

    /// Build with a caller-supplied selector prefix and chrome mode.
    ///
    /// `prefix` is the common start of every selector (`{prefix}-page`,
    /// `{prefix}-node-*`, ...); it carries no trailing dash.
    pub fn new_with_prefix(
        repo_name: impl Into<String>,
        flow: FlowView,
        prefix: impl Into<String>,
        mode: FlowDetailMode,
    ) -> Self {
        let selected = flow.graph.as_ref().and_then(first_readable_step);
        Self {
            repo: repo_name.into(),
            flow,
            selected,
            based_on: None,
            scroll: ScrollHandle::new(),
            prefix: prefix.into(),
            mode,
        }
    }

    /// Carry a transient `from <based_on>` label into the detail header. Pass
    /// the caller's in-memory example label; it is shown only while set and is
    /// never written to the flow file.
    pub fn with_based_on(mut self, based_on: impl Into<String>) -> Self {
        self.based_on = transient_label(based_on.into());
        self
    }

    /// Update or clear the transient `from <based_on>` label after the entity
    /// exists, as a route or refresh does.
    pub fn set_based_on(&mut self, based_on: Option<String>, cx: &mut Context<Self>) {
        let based_on = based_on.and_then(transient_label);
        if self.based_on != based_on {
            self.based_on = based_on;
            cx.notify();
        }
    }

    /// The transient `from <based_on>` label currently shown, if any.
    pub fn based_on(&self) -> Option<&str> {
        self.based_on.as_deref()
    }

    /// Point the detail (or preview) at `repo_name`'s `flow`, as a route or a
    /// scan refresh does.
    ///
    /// The previous step and the scroll offset survive whenever the same flow
    /// is still shown and the selected step still exists. A different flow, a
    /// step that disappeared or a flow with no graph resets the selection to
    /// the first enabled step (else the first step, else nothing) and the
    /// diagram to the top. A different flow also clears the transient
    /// based-on label; pass the new flow's label with [`Self::set_based_on`]
    /// (or [`Self::with_based_on`]) when it has one.
    pub fn show(&mut self, repo_name: impl Into<String>, flow: FlowView, cx: &mut Context<Self>) {
        let repo = repo_name.into();
        if self.repo == repo && self.flow == flow {
            return;
        }
        let same_flow = self.flow.path == flow.path
            && self.flow.source == flow.source
            && self.flow.id == flow.id;
        let survives = self.selected.as_deref().is_some_and(|id| {
            flow.graph
                .as_ref()
                .and_then(|graph| graph.step(id))
                .is_some()
        });
        let keep = same_flow && survives;
        self.repo = repo;
        self.flow = flow;
        if !same_flow {
            // The caller's transient "from ..." label names the flow it was
            // passed for; it never carries over to another flow.
            self.based_on = None;
        }
        if !keep {
            self.selected = self.flow.graph.as_ref().and_then(first_readable_step);
            self.scroll.set_offset(point(px(0.), px(0.)));
        }
        cx.notify();
    }

    /// Select `id` when the graph carries that step, as clicking its node does.
    /// Returns whether the step exists.
    pub fn select_step(&mut self, id: &str, cx: &mut Context<Self>) -> bool {
        let exists = self
            .flow
            .graph
            .as_ref()
            .is_some_and(|graph| graph.step(id).is_some());
        if !exists {
            return false;
        }
        if self.selected.as_deref() != Some(id) {
            self.selected = Some(id.to_owned());
            cx.notify();
        }
        true
    }

    /// The selected step's id, when one is selected.
    pub fn selected_step(&self) -> Option<&str> {
        self.selected.as_deref()
    }

    /// The flow this entity is showing.
    pub fn flow(&self) -> &FlowView {
        &self.flow
    }

    /// The repository display name this entity is showing.
    pub fn repository(&self) -> &str {
        &self.repo
    }

    /// The chrome this entity draws.
    pub fn mode(&self) -> FlowDetailMode {
        self.mode
    }

    /// The selector prefix this entity uses.
    pub fn prefix(&self) -> &str {
        &self.prefix
    }

    /// The diagram scroller's current offset, for a headless probe that
    /// checks scroll preservation.
    #[doc(hidden)]
    pub fn scroll_offset_for_probe(&self) -> (f32, f32) {
        let offset = self.scroll.offset();
        (f32::from(offset.x), f32::from(offset.y))
    }

    /// The honest error message for a broken, unreadable or missing flow.
    fn invalid_message(&self) -> Option<String> {
        if let Some(problem) = &self.flow.problem {
            return Some(problem.clone());
        }
        if self.flow.graph.is_none() {
            return Some("The flow file has no readable graph.".to_owned());
        }
        None
    }

    /// The screen header: the back link, the flow name, one meta line
    /// (repositories glyph, repository, size, plus `from <based_on>` only
    /// when a transient label was passed) and the two integration actions.
    /// Flow facts live in the inspector, not here.
    fn render_header(&self, prefix: &str, cx: &mut Context<Self>) -> AnyElement {
        let back_selector = format!("{prefix}-back");
        let back = div()
            .id(SharedString::from(back_selector.clone()))
            .debug_selector(move || back_selector.clone())
            .a11y_button("Back to flows")
            .test_support()
            .cursor_pointer()
            .tab_index(0)
            .self_start()
            .flex_shrink_0()
            .flex()
            .items_center()
            .gap(px(4.))
            .h(px(theme::scaled(24.)))
            .rounded(px(4.))
            .text_size(px(theme::font_sub()))
            .text_color(theme::text_muted())
            .hover(|style| style.text_color(theme::text()))
            .focus_visible(|style| style.text_color(theme::text()).bg(theme::raised()))
            .on_click(cx.listener(|_this, _, _, cx| {
                cx.emit(FlowDetailEvent::Back);
            }))
            .on_key_down(cx.listener(|_this, event: &KeyDownEvent, _, cx| {
                if matches!(event.keystroke.key.as_str(), "enter" | "space" | " ") {
                    cx.emit(FlowDetailEvent::Back);
                    cx.stop_propagation();
                }
            }))
            .child(div().flex_shrink_0().child("←"))
            .child(div().child("Back to flows"));

        let open_event = FlowDetailEvent::OpenInEditor {
            repo: self.repo.clone(),
            flow: self.flow.flow_ref(),
            path: self.flow.path.clone(),
        };
        let open_selector = format!("{prefix}-open-editor");
        let open = div()
            .debug_selector(move || open_selector.clone())
            .flex_shrink_0()
            .child(controls::button(
                SharedString::from(format!("{prefix}-open-editor-button")),
                "Open in flow editor",
                controls::BtnKind::Outline,
                theme::accent(),
                theme::font_control(),
                true,
                cx.listener(move |_this, _, _, cx| {
                    cx.emit(open_event.clone());
                }),
            ));

        let title = self.flow.label();
        let title_selector = format!("{prefix}-title");
        let title_heading = div()
            .id(SharedString::from(title_selector.clone()))
            .debug_selector(move || title_selector.clone())
            .role(Role::Heading)
            .aria_label(title.clone())
            .test_support()
            .min_w_0()
            .truncate()
            .text_size(px(theme::font_screen_title()))
            .font_weight(FontWeight::SEMIBOLD)
            .text_color(theme::text())
            .child(title);

        // A broken or missing flow has no readable counts: the meta line
        // names the repository only, beside the honest error panel, rather
        // than printing a zero count that is not a fact of the file.
        let valid = self.invalid_message().is_none();
        let size = flow_size(&self.flow);
        let mut meta_text = self.repo.clone();
        if valid {
            meta_text.push_str(&format!(" · {size}"));
            if let Some(based_on) = &self.based_on {
                meta_text.push_str(&format!(" · from {based_on}"));
            }
        }
        let meta_selector = format!("{prefix}-meta");
        let mut meta = div()
            .id(SharedString::from(meta_selector.clone()))
            .debug_selector(move || meta_selector.clone())
            .role(Role::Group)
            .aria_label(meta_text)
            .test_support()
            .flex()
            .items_center()
            .gap(px(6.))
            .mt(px(4.))
            .min_w_0()
            .text_size(px(theme::font_micro()))
            .line_height(relative(1.45))
            .text_color(theme::text_muted())
            .child(icon(
                "icons/icon-repos.svg",
                px(theme::icon_tiny()),
                theme::text_muted(),
            ))
            .child(div().min_w_0().truncate().child(self.repo.clone()));
        if valid {
            meta = meta
                .child(
                    div()
                        .flex_shrink_0()
                        .text_color(theme::line_strong())
                        .child("·"),
                )
                .child(div().flex_shrink_0().child(size));
        }
        if valid && let Some(based_on) = &self.based_on {
            let based_selector = format!("{prefix}-based-on");
            meta = meta
                .child(
                    div()
                        .flex_shrink_0()
                        .text_color(theme::line_strong())
                        .child("·"),
                )
                .child(
                    div()
                        .id(SharedString::from(based_selector.clone()))
                        .debug_selector(move || based_selector.clone())
                        .flex_shrink_0()
                        .child(format!("from {based_on}")),
                );
        }

        let header_selector = format!("{prefix}-header");
        let header = div()
            .id(SharedString::from(header_selector.clone()))
            .debug_selector(move || header_selector.clone())
            .flex_shrink_0()
            .flex()
            .flex_row()
            .items_end()
            .gap(px(24.))
            .px(px(theme::scaled(shell::DETAIL_PADDING)))
            .pt(px(theme::scaled(12.)))
            .pb(px(theme::scaled(14.)))
            .border_b_1()
            .border_color(theme::hairline())
            .bg(theme::panel())
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap(px(2.))
                    .child(back)
                    .child(title_heading)
                    .child(meta),
            )
            .child(open);
        header.into_any_element()
    }

    /// The graph as a picture: a node per step and a loop per declared edge.
    /// No node carries a run state; pressing a node only selects its step.
    fn render_diagram(
        layout: &Layout,
        prefix: &str,
        selected: Option<&str>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let diagram_selector = format!("{prefix}-diagram");
        let node_prefix = prefix.to_owned();
        let mark_prefix = prefix.to_owned();
        let node_selector = move |node: &Node| format!("{node_prefix}-node-{}", node.id);
        let mark_selector = move |node: &Node| format!("{mark_prefix}-selected-{}", node.id);
        let node_label = |node: &Node| -> String {
            format!(
                "Step {}, {}{}",
                node.id,
                graph::kind_word(node.kind),
                if node.enabled { "" } else { ", disabled" }
            )
        };
        let no_state = |_: &str| -> Option<StepState> { None };
        graph::Diagram {
            layout,
            selected,
            debug_selector: &diagram_selector,
            node_selector: &node_selector,
            mark_selector: &mark_selector,
            node_label: &node_label,
            node_state: &no_state,
        }
        .render(
            |this, id, _window, cx| {
                this.select_step(id, cx);
            },
            cx,
        )
    }

    fn render_page(&self, cx: &mut Context<Self>) -> AnyElement {
        let prefix = self.prefix.clone();
        let prefix = prefix.as_str();
        let page_selector = format!("{prefix}-page");
        let mut page = div()
            .id(SharedString::from(page_selector.clone()))
            .debug_selector(move || page_selector.clone())
            .flex()
            .flex_col()
            .size_full()
            .min_w_0()
            .min_h_0()
            .bg(theme::surface());

        if self.mode == FlowDetailMode::Detail {
            page = page.child(self.render_header(prefix, cx));
        }

        if let Some(message) = self.invalid_message() {
            let relative = relative_flow_path(&self.flow.path);
            page = page.child(render_error_panel(prefix, &self.repo, &relative, &message));
            return page.into_any_element();
        }

        let Some(graph) = self.flow.graph.as_ref() else {
            // `invalid_message` already covers a missing graph; an honest
            // panel is better than a panic if the two ever disagree.
            let relative = relative_flow_path(&self.flow.path);
            page = page.child(render_error_panel(
                prefix,
                &self.repo,
                &relative,
                "The flow file has no readable graph.",
            ));
            return page.into_any_element();
        };

        if graph.steps.is_empty() {
            page = page.child(render_empty_panel(prefix));
            return page.into_any_element();
        }

        let layout = graph::live_layout(graph);
        let selected = self
            .selected
            .as_deref()
            .filter(|id| graph.step(id).is_some())
            .map(str::to_owned)
            .or_else(|| first_readable_step(graph));
        let reading = selected
            .as_deref()
            .and_then(|id| graph.step(id))
            .map(|step| step_reading(graph, step));
        let position = selected
            .as_deref()
            .and_then(|id| graph.steps.iter().position(|step| step.id == id))
            .map(|index| (index + 1, graph.steps.len()));
        let loops = loop_facts(graph);
        let diagram = Self::render_diagram(&layout, prefix, selected.as_deref(), cx);
        let column = render_column(prefix, &layout, diagram, &loops, &self.scroll);
        let facts = flow_facts(&self.repo, &self.flow);
        let inspector = render_inspector(prefix, reading.as_ref(), position, &facts);
        page = page.child(
            div()
                .flex()
                .flex_row()
                .flex_1()
                .min_w_0()
                .min_h_0()
                .child(column)
                .child(inspector),
        );
        page.into_any_element()
    }
}

impl Render for FlowDetail {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.render_page(cx)
    }
}

impl EventEmitter<FlowDetailEvent> for FlowDetail {}

/// The first step a reader can land on after a flow changes: the first enabled
/// step in declaration order, else the first step, else none. Deterministic
/// and independent of the previous selection.
fn first_readable_step(graph: &Workflow) -> Option<String> {
    graph
        .enabled_steps()
        .next()
        .or_else(|| graph.steps.first())
        .map(|step| step.id.clone())
}

/// The kind glyph a step header draws, matching the workflow editor.
pub(crate) fn kind_glyph(kind: StepKind) -> &'static str {
    match kind {
        StepKind::Harness => "icons/icon-terminal.svg",
        StepKind::Gate => "icons/icon-gate.svg",
        StepKind::Question => "icons/icon-help.svg",
        StepKind::Merge => "icons/icon-merge.svg",
        StepKind::Summary => "icons/icon-file.svg",
        StepKind::Cleanup => "icons/icon-trash.svg",
    }
}

/// The kind glyph's hue, matching the workflow editor and the step chain.
fn kind_color(kind: StepKind) -> gpui::Rgba {
    match kind {
        StepKind::Harness => theme::accent_ink(),
        StepKind::Gate => theme::OK,
        StepKind::Question => theme::WARN,
        StepKind::Merge => theme::PR,
        StepKind::Summary => theme::text_muted(),
        StepKind::Cleanup => theme::text_muted(),
    }
}

/// A whitespace-only transient label is no label: the header never invents
/// one and never shows an empty `from`.
fn transient_label(label: String) -> Option<String> {
    (!label.trim().is_empty()).then_some(label)
}

/// The quiet heading over the diagram: the pane's title and the one hint that
/// explains the arrows' direction and the accent loops.
fn render_graph_head(prefix: &str) -> AnyElement {
    let head_selector = format!("{prefix}-graph-head");
    let title_selector = format!("{prefix}-graph-title");
    let hint_selector = format!("{prefix}-graph-hint");
    let hint = "Arrows read downwards; accent arrows loop back";
    div()
        .id(SharedString::from(head_selector.clone()))
        .debug_selector(move || head_selector.clone())
        .flex_shrink_0()
        .flex()
        .items_baseline()
        .gap(px(8.))
        .min_w_0()
        .px(px(theme::scaled(20.)))
        .pt(px(theme::scaled(14.)))
        .pb(px(theme::scaled(2.)))
        .child(
            div()
                .id(SharedString::from(title_selector.clone()))
                .debug_selector(move || title_selector.clone())
                .role(Role::Heading)
                .aria_label("Flow diagram")
                .test_support()
                .flex_shrink_0()
                .text_size(px(theme::font_micro()))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(theme::text_dim())
                .child("Flow diagram"),
        )
        .child(
            div()
                .id(SharedString::from(hint_selector.clone()))
                .debug_selector(move || hint_selector.clone())
                .role(Role::Status)
                .aria_label(hint)
                .test_support()
                .flex_1()
                .min_w_0()
                .truncate()
                .text_size(px(theme::font_micro()))
                .text_color(theme::text_muted())
                .child(hint),
        )
        .into_any_element()
}

/// The left column: the quiet diagram heading, the diagram scroller and,
/// below it, the Loops legend.
fn render_column(
    prefix: &str,
    layout: &Layout,
    diagram: AnyElement,
    loops: &[EdgeFact],
    scroll: &ScrollHandle,
) -> AnyElement {
    let column_selector = format!("{prefix}-column");
    let scroll_selector = format!("{prefix}-scroll");
    let scroller = div()
        .id(SharedString::from(scroll_selector.clone()))
        .debug_selector(move || scroll_selector.clone())
        .flex()
        .flex_col()
        .flex_1()
        .min_h_0()
        .min_w_0()
        .overflow_x_scroll()
        .overflow_y_scroll()
        .track_scroll(scroll)
        .px(px(theme::scaled(graph::DIAGRAM_PADDING)))
        .py(px(theme::scaled(graph::DIAGRAM_PADDING)))
        .child(diagram);
    div()
        .id(SharedString::from(column_selector.clone()))
        .debug_selector(move || column_selector.clone())
        .flex()
        .flex_col()
        .flex_shrink(1.)
        .w(px(layout.column_width()))
        .min_w(px(theme::scaled(DIAGRAM_MIN_WIDTH)))
        .max_w(relative(DIAGRAM_MAX_SHARE))
        .h_full()
        .min_h_0()
        .bg(theme::surface())
        .child(render_graph_head(prefix))
        .child(scroller)
        .child(render_loops(prefix, loops))
        .into_any_element()
}

/// The Loops legend below the graph: every declared edge, sender included,
/// in the order [`Workflow::edges`] returns. It sits quietly on the page
/// surface with the arc glyph, as in the design.
fn render_loops(prefix: &str, loops: &[EdgeFact]) -> AnyElement {
    let legend_selector = format!("{prefix}-loops");
    let title_selector = format!("{prefix}-loops-title");
    let mut content = div()
        .flex_1()
        .min_w_0()
        .flex()
        .flex_wrap()
        .items_baseline()
        .gap_x(px(10.))
        .gap_y(px(2.))
        .text_size(px(theme::font_micro()))
        .line_height(relative(1.45))
        .text_color(theme::text_muted())
        .child(
            div()
                .id(SharedString::from(title_selector.clone()))
                .debug_selector(move || title_selector.clone())
                .role(Role::Heading)
                .aria_label("Loops")
                .test_support()
                .flex_shrink_0()
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(theme::text_dim())
                .child("Loops"),
        );
    if loops.is_empty() {
        let empty_selector = format!("{prefix}-loops-empty");
        content = content.child(
            div()
                .id(SharedString::from(empty_selector.clone()))
                .debug_selector(move || empty_selector.clone())
                .role(Role::Status)
                .aria_label("No loops declared.")
                .test_support()
                .child("No loops declared."),
        );
    } else {
        for (index, edge) in loops.iter().enumerate() {
            let selector = format!("{prefix}-loop-{index}");
            let line = edge.line();
            content = content.child(
                div()
                    .id(SharedString::from(selector.clone()))
                    .debug_selector(move || selector.clone())
                    .role(Role::Group)
                    .aria_label(line.clone())
                    .test_support()
                    .min_w_0()
                    .whitespace_normal()
                    .child(line),
            );
        }
    }
    div()
        .id(SharedString::from(legend_selector.clone()))
        .debug_selector(move || legend_selector.clone())
        .flex_shrink_0()
        .flex()
        .flex_row()
        .items_start()
        .gap(px(7.))
        .min_w_0()
        .px(px(theme::scaled(20.)))
        .pt(px(theme::scaled(6.)))
        .pb(px(theme::scaled(14.)))
        .child(div().flex_shrink_0().mt(px(theme::scaled(2.))).child(icon(
            "icons/icon-arc.svg",
            px(theme::icon_tiny()),
            theme::accent_ink(),
        )))
        .child(content)
        .into_any_element()
}

/// One inspector fact row: the quiet label column and a wrapping value.
/// `separated` draws the subtle rule above every row after the first in its
/// group, as in the design's read-only column.
fn inspector_fact_row(selector: &str, fact: &Fact, separated: bool) -> AnyElement {
    let selector = selector.to_owned();
    div()
        .id(SharedString::from(selector.clone()))
        .debug_selector(move || selector.clone())
        .role(Role::Group)
        .aria_label(fact.accessible())
        .test_support()
        .flex()
        .items_start()
        .gap(px(10.))
        .py(px(theme::scaled(6.)))
        .when(separated, |row| {
            row.border_t_1().border_color(theme::border_light())
        })
        .child(
            div()
                .flex_shrink_0()
                .w(px(theme::scaled(LABEL_WIDTH)))
                .text_size(px(theme::font_micro()))
                .line_height(relative(1.45))
                .text_color(theme::text_muted())
                .child(fact.label.clone()),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .whitespace_normal()
                .line_height(relative(1.45))
                .text_size(px(theme::font_label()))
                .text_color(theme::text_dim())
                .when(fact.mono, |value| {
                    value
                        .font_family(theme::code_font())
                        .text_color(theme::text())
                })
                .child(fact.value.clone()),
        )
        .into_any_element()
}

/// The right column: the selected step's complete read-only reading in one
/// quiet column, then the flow's own facts below a divider.
fn render_inspector(
    prefix: &str,
    reading: Option<&StepReading>,
    position: Option<(usize, usize)>,
    facts: &[Fact],
) -> AnyElement {
    let inspector_selector = format!("{prefix}-inspector");
    let inspector = div()
        .id(SharedString::from(inspector_selector.clone()))
        .debug_selector(move || inspector_selector.clone())
        .role(Role::Group)
        .aria_label("Step details")
        .test_support()
        .flex()
        .flex_col()
        .flex_1()
        .min_w(px(INSPECTOR_MIN_WIDTH))
        .h_full()
        .min_h_0()
        .bg(theme::panel())
        .border_l_1()
        .border_color(theme::hairline());
    let Some(reading) = reading else {
        let empty_selector = format!("{prefix}-inspector-empty");
        return inspector
            .child(
                div()
                    .id(SharedString::from(empty_selector.clone()))
                    .debug_selector(move || empty_selector.clone())
                    .role(Role::Status)
                    .aria_label("No step is selected")
                    .test_support()
                    .p(px(24.))
                    .text_size(px(theme::font_sub()))
                    .text_color(theme::text_muted())
                    .child("No step is selected."),
            )
            .into_any_element();
    };

    let head_selector = format!("{prefix}-step-head");
    let title_selector = format!("{prefix}-step-title");
    let kind_selector = format!("{prefix}-step-kind");
    let kind_word = graph::kind_word(reading.kind);
    let kind_line = match position {
        Some((index, total)) => format!("{kind_word} · step {index} of {total}"),
        None => kind_word.to_owned(),
    };
    let header = div()
        .id(SharedString::from(head_selector.clone()))
        .debug_selector(move || head_selector.clone())
        .flex()
        .items_start()
        .gap(px(9.))
        .px(px(theme::scaled(16.)))
        .pt(px(theme::scaled(14.)))
        .pb(px(theme::scaled(10.)))
        .child(
            div()
                .flex_shrink_0()
                .w(px(theme::scaled(STEP_ICON_TILE)))
                .h(px(theme::scaled(STEP_ICON_TILE)))
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(6.))
                .border_1()
                .border_color(theme::hairline())
                .bg(theme::surface())
                .child(icon(
                    kind_glyph(reading.kind),
                    px(theme::icon_small()),
                    kind_color(reading.kind),
                )),
        )
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .gap(px(1.))
                .child(
                    div()
                        .id(SharedString::from(title_selector.clone()))
                        .debug_selector(move || title_selector.clone())
                        .role(Role::Heading)
                        .aria_label(reading.id.clone())
                        .test_support()
                        .min_w_0()
                        .whitespace_normal()
                        .text_size(px(theme::font_name()))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(theme::text())
                        .child(reading.id.clone()),
                )
                .child(
                    div()
                        .id(SharedString::from(kind_selector.clone()))
                        .debug_selector(move || kind_selector.clone())
                        .role(Role::Status)
                        .aria_label(kind_line.clone())
                        .test_support()
                        .text_size(px(theme::font_micro()))
                        .text_color(theme::text_muted())
                        .child(kind_line),
                ),
        );

    let body_selector = format!("{prefix}-inspector-body");
    let mut body = div()
        .id(SharedString::from(body_selector.clone()))
        .debug_selector(move || body_selector.clone())
        .flex()
        .flex_col()
        .flex_1()
        .min_h_0()
        .overflow_y_scroll()
        .px(px(theme::scaled(16.)))
        .pb(px(theme::scaled(20.)));
    for section in &reading.sections {
        let section_selector = format!("{prefix}-section-{}", section.key);
        let heading_selector = format!("{prefix}-section-heading-{}", section.key);
        let title = section.title;
        let mut group = div()
            .id(SharedString::from(section_selector.clone()))
            .debug_selector(move || section_selector.clone())
            .flex()
            .flex_col()
            .child(
                div()
                    .id(SharedString::from(heading_selector.clone()))
                    .debug_selector(move || heading_selector.clone())
                    .role(Role::Heading)
                    .aria_label(title)
                    .test_support()
                    .pt(px(theme::scaled(10.)))
                    .pb(px(theme::scaled(3.)))
                    .text_size(px(theme::font_micro()))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(theme::text_muted())
                    .child(title),
            );
        for (row_index, fact) in section.facts.iter().enumerate() {
            let selector = format!("{prefix}-fact-{}", fact.key);
            group = group.child(inspector_fact_row(&selector, fact, row_index > 0));
        }
        body = body.child(group);
    }

    let divider_selector = format!("{prefix}-inspector-divider");
    body = body.child(
        div()
            .id(SharedString::from(divider_selector.clone()))
            .debug_selector(move || divider_selector.clone())
            .flex_shrink_0()
            .h(px(1.))
            .w_full()
            .my(px(theme::scaled(4.)))
            .bg(theme::hairline()),
    );

    let facts_selector = format!("{prefix}-flow-facts");
    let mut facts_group = div()
        .id(SharedString::from(facts_selector.clone()))
        .debug_selector(move || facts_selector.clone())
        .role(Role::Group)
        .aria_label("Flow facts")
        .test_support()
        .flex()
        .flex_col();
    for (row_index, fact) in facts.iter().enumerate() {
        let selector = format!("{prefix}-fact-{}", fact.key);
        facts_group = facts_group.child(inspector_fact_row(&selector, fact, row_index > 0));
    }
    body = body.child(facts_group);
    inspector.child(header).child(body).into_any_element()
}

/// The honest error panel for a broken or missing flow: the repository, the
/// relative path and the store's problem, with no diagram and no facts.
fn render_error_panel(prefix: &str, repo: &str, relative_path: &str, message: &str) -> AnyElement {
    let panel_selector = format!("{prefix}-error");
    let title_selector = format!("{prefix}-error-title");
    let path_selector = format!("{prefix}-error-path");
    let message_selector = format!("{prefix}-error-message");
    let title = "This flow could not be shown";
    div()
        .id(SharedString::from(panel_selector.clone()))
        .debug_selector(move || panel_selector.clone())
        .role(Role::Alert)
        .aria_label("Flow error")
        .test_support()
        .flex()
        .flex_col()
        .flex_1()
        .min_h_0()
        .min_w_0()
        .items_center()
        .justify_center()
        .gap(px(10.))
        .p(px(24.))
        .child(icon(
            "icons/icon-info.svg",
            px(theme::icon_medium()),
            theme::text_muted(),
        ))
        .child(
            div()
                .id(SharedString::from(title_selector.clone()))
                .debug_selector(move || title_selector.clone())
                .role(Role::Heading)
                .aria_label(title)
                .test_support()
                .text_size(px(theme::font_heading()))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(theme::text())
                .child(title),
        )
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(6.))
                .text_size(px(theme::font_sub()))
                .text_color(theme::text_muted())
                .child(div().child(repo.to_owned()))
                .child(div().child("·"))
                .child(
                    div()
                        .id(SharedString::from(path_selector.clone()))
                        .debug_selector(move || path_selector.clone())
                        .role(Role::Status)
                        .aria_label(relative_path.to_owned())
                        .test_support()
                        .font_family(theme::code_font())
                        .text_size(px(theme::font_mono_meta()))
                        .child(relative_path.to_owned()),
                ),
        )
        .child(
            div()
                .id(SharedString::from(message_selector.clone()))
                .debug_selector(move || message_selector.clone())
                .role(Role::Status)
                .aria_label(message.to_owned())
                .test_support()
                .max_w(px(640.))
                .whitespace_normal()
                .text_size(px(theme::font_sub()))
                .line_height(relative(1.45))
                .text_color(theme::text_dim())
                .child(message.to_owned()),
        )
        .child(
            div()
                .text_size(px(theme::font_micro()))
                .text_color(theme::text_muted())
                .child("No diagram or step facts are shown for a flow that could not be read."),
        )
        .into_any_element()
}

/// The valid-but-empty flow state: facts and header still stand, the body says
/// there is nothing to draw instead of showing an empty diagram.
fn render_empty_panel(prefix: &str) -> AnyElement {
    let selector = format!("{prefix}-empty");
    div()
        .id(SharedString::from(selector.clone()))
        .debug_selector(move || selector.clone())
        .role(Role::Status)
        .aria_label("This flow has no steps")
        .test_support()
        .flex()
        .flex_col()
        .flex_1()
        .min_h_0()
        .items_center()
        .justify_center()
        .gap(px(6.))
        .p(px(24.))
        .child(icon(
            "icons/icon-flow.svg",
            px(theme::icon_medium()),
            theme::text_muted(),
        ))
        .child(
            div()
                .text_size(px(theme::font_heading()))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(theme::text())
                .child("No steps"),
        )
        .child(
            div()
                .text_size(px(theme::font_sub()))
                .text_color(theme::text_muted())
                .child("This flow declares no steps, so there is no diagram to inspect."),
        )
        .into_any_element()
}
