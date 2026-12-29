//! The picture's nodes: the boxes the workflow editor and the Run rail lay
//! over the routed canvas.
//!
//! The drawing is the same read-only picture in both places: a node per step,
//! the step's kind glyph and id, its run state when the caller has one, and the
//! accent mark on the selected node. Only what a node is called and what
//! pressing it does belong to the caller, so the editor and the rail cannot
//! drift into two different drawings.

use std::rc::Rc;

use gpui::prelude::*;
use gpui::{AnyElement, Context, FontWeight, Role, SharedString, Window, div, px};
use gpui_kit::TestSupportExt as _;
use warpui_kit_core::{A11y as _, icon};

use crate::store::StepState;
use crate::theme;

use super::layout::{Layout, Node};
use super::paint;

/// What pressing a node runs: the caller's selection handler, shared by every
/// node's click listener.
type NodeSelect<T> = Rc<dyn Fn(&mut T, &str, &mut Window, &mut Context<T>)>;

/// The read-only picture as the caller wants it named and wired.
pub struct Diagram<'a> {
    /// The picture [`super::live_layout`] placed.
    pub layout: &'a Layout,
    /// The step whose node carries the selection mark.
    pub selected: Option<&'a str>,
    /// The debug selector of the stage the picture is drawn on.
    pub debug_selector: &'a str,
    /// The debug selector of one node.
    pub node_selector: &'a dyn Fn(&Node) -> String,
    /// The debug selector of the selected node's mark.
    pub mark_selector: &'a dyn Fn(&Node) -> String,
    /// The node's accessible name.
    pub node_label: &'a dyn Fn(&Node) -> String,
    /// The run's state for a step, when it has one.
    pub node_state: &'a dyn Fn(&str) -> Option<StepState>,
}

impl Diagram<'_> {
    /// Draw the picture, calling `on_select` with the step id a node press
    /// names. The caller owns the meaning of selection; this component never
    /// changes the workflow.
    pub fn render<T: 'static>(
        self,
        on_select: impl Fn(&mut T, &str, &mut Window, &mut Context<T>) + 'static,
        cx: &mut Context<T>,
    ) -> AnyElement {
        let Diagram {
            layout,
            selected,
            debug_selector,
            node_selector,
            mark_selector,
            node_label,
            node_state,
        } = self;
        let metrics = layout.metrics();
        let stage_selector = debug_selector.to_owned();
        let mut stage = div()
            .debug_selector(move || stage_selector.clone())
            .relative()
            .w(px(layout.width))
            .h(px(layout.height))
            .child(paint(layout.clone(), (0., 0.), |link| {
                if link.back {
                    theme::accent().into()
                } else {
                    theme::line_strong().into()
                }
            }));
        let on_select: NodeSelect<T> = Rc::new(on_select);
        for node in &layout.nodes {
            let selector = (node_selector)(node);
            let is_selected = selected == Some(node.id.as_str());
            let state = node_state(&node.id);
            let label = (node_label)(node);
            let enabled = node.enabled;
            let step_id = node.id.clone();
            let handler = Rc::clone(&on_select);
            let key_handler = Rc::clone(&on_select);
            let mut card = div()
                .id(SharedString::from(selector.clone()))
                .debug_selector({
                    let selector = selector.clone();
                    move || selector.clone()
                })
                .a11y_option(label, is_selected)
                .tab_index(0)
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
                .on_click(cx.listener({
                    let step_id = step_id.clone();
                    move |this, _, window, cx| {
                        handler(this, &step_id, window, cx);
                    }
                }))
                .on_key_down(
                    cx.listener(move |this, event: &gpui::KeyDownEvent, window, cx| {
                        if matches!(event.keystroke.key.as_str(), "enter" | "space" | " ") {
                            window.prevent_default();
                            cx.stop_propagation();
                            key_handler(this, &step_id, window, cx);
                        }
                    }),
                );
            card = card.child(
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
                        .role(Role::Status)
                        .aria_label(format!("{}: {}", node.id, state.label()))
                        .test_support()
                        .text_size(px(theme::font_micro()))
                        .text_color(crate::ui::run::state_color_public(state))
                        .child(state.label()),
                );
            } else {
                // The compact vocabulary the box fits: one word of kind, and at
                // most one marker. The long sentence the list rows use is
                // truncated at this width, and an ellipsis is not a label.
                card = card.child(
                    div()
                        .text_size(px(theme::font_micro()))
                        .text_color(theme::text_muted())
                        .child(node.meta()),
                );
            }
            // The selection mark is the last child, so it paints over the
            // canvas, over the node's border and over its text.
            if is_selected {
                let mark = (mark_selector)(node);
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
}
