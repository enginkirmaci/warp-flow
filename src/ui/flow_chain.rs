//! The compact step chain shared by repository flow cards and the New flow
//! draft card.
//!
//! One chip per step, joined by `›`, with the step's kind glyph and its kind
//! colour: the same vocabulary the workflow diagram and Flow detail use. The
//! plain-language chain stays the accessible name so a probe (or a screen
//! reader) reads the whole order at once.

use gpui::prelude::*;
use gpui::{AnyElement, IntoElement, Role, SharedString, div, px};
use gpui_kit::TestSupportExt as _;
use warp_flow_core::graph::{StepKind, Workflow};
use warpui_kit_core::icon;

use crate::theme;
use crate::ui::flow_detail::kind_glyph;

/// The plain chain name, e.g. `analyze → approve-plan → code`.
pub(crate) fn chain_label(workflow: &Workflow) -> String {
    workflow
        .steps
        .iter()
        .map(|step| step.id.clone())
        .collect::<Vec<_>>()
        .join(" → ")
}

fn kind_color(kind: StepKind) -> gpui::Rgba {
    match kind {
        StepKind::Gate => theme::OK,
        StepKind::Question => theme::WARN,
        StepKind::Merge => theme::PR,
        StepKind::Harness | StepKind::Cleanup | StepKind::Summary => theme::text_dim(),
    }
}

/// Render `workflow`'s steps as a wrapping row of kind-coloured chips under
/// `selector`. The caller keeps the plain chain as the accessible name.
pub(crate) fn render_chain(selector: impl Into<SharedString>, workflow: &Workflow) -> AnyElement {
    let selector = selector.into();
    let debug_selector = selector.clone();
    let label = chain_label(workflow);
    let mut chain = div()
        .id(selector)
        .debug_selector(move || debug_selector.to_string())
        .role(Role::Group)
        .aria_label(label)
        .test_support()
        .flex()
        .flex_wrap()
        .items_center()
        .gap_y(px(3.))
        .gap_x(px(4.))
        .min_w_0();
    for (index, step) in workflow.steps.iter().enumerate() {
        if index > 0 {
            chain = chain.child(
                div()
                    .flex_shrink_0()
                    .text_size(px(theme::font_micro()))
                    .text_color(theme::text_muted())
                    .child("›"),
            );
        }
        let color = kind_color(step.kind);
        chain = chain.child(
            div()
                .flex()
                .items_center()
                .gap(px(4.))
                .h(px(theme::CHIP_HEIGHT))
                .px(px(6.))
                .rounded(px(4.))
                .border_1()
                .border_color(theme::border_light())
                .bg(theme::well())
                .font_family(theme::code_font())
                .text_size(px(theme::font_micro()))
                .text_color(color)
                .child(icon(kind_glyph(step.kind), px(12.), color))
                .child(step.id.clone()),
        );
    }
    chain.into_any_element()
}
