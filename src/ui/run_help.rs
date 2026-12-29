//! The New run page's onboarding surfaces: a compact "How runs work"
//! explainer and the first-run checklist.
//!
//! Both are derived from the page's real state and never from a fixture: the
//! checklist ticks the repository, request and flow items only while the form
//! actually satisfies them, and the explainer names the four human-visible
//! phases of a run in order (request, plan/approve, code/gates/review and
//! merge/summary/approve). Nothing here writes, starts a host or invents a
//! run state; the panels are read-only onboarding copy.

use crate::theme;
use gpui::prelude::*;
use gpui::{AnyElement, FontWeight, IntoElement, Role, SharedString, div, px, relative};
use gpui_kit::TestSupportExt as _;

/// The four phases of a run shown in the explainer, in order. The exact words
/// are the product's vocabulary: a first run goes request → plan/approve →
/// code/gates/review → merge/summary/approve.
pub(crate) const HOW_RUNS_WORK_STEPS: [(&str, &str, &str); 4] = [
    (
        "request",
        "1 · Request",
        "Describe the task and attach context. Create files it; nothing runs yet.",
    ),
    (
        "plan",
        "2 · Plan & approve",
        "Press Start: the flow analyzes and writes a plan; you approve or send it back.",
    ),
    (
        "code",
        "3 · Code, gates & review",
        "Tasks are implemented on branches; gates check the repo and review reads the delta.",
    ),
    (
        "merge",
        "4 · Merge, summary & approve",
        "Merges land on main; read the summary and approve the result before cleanup.",
    ),
];

/// The real New run form state the checklist reflects.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct ChecklistState {
    /// The chosen repository is configured in the app.
    pub(crate) repo_configured: bool,
    /// A request or source is present.
    pub(crate) request_ready: bool,
    /// A flow resolves and can be pinned by Create.
    pub(crate) flow_ready: bool,
}

impl ChecklistState {
    /// The four checklist rows: `(selector suffix, text, done)`. The last row
    /// is the post-Create Start step, so it stays for the person to do after
    /// the page closes.
    pub(crate) fn rows(&self) -> [(&'static str, &'static str, bool); 4] {
        [
            ("repo", "Repository chosen", self.repo_configured),
            (
                "request",
                "Describe the request or attach a file",
                self.request_ready,
            ),
            ("flow", "A flow is ready to pin", self.flow_ready),
            ("start", "Press Create run, then Start in Triage", false),
        ]
    }
}

/// The compact "How runs work" panel: the four phases of a run in order.
pub(crate) fn how_runs_work() -> AnyElement {
    let mut panel = div()
        .id("flow-new-run-help")
        .debug_selector(|| "flow-new-run-help".into())
        .role(Role::Group)
        .aria_label(
            "How runs work steps: request, plan and approve, code and gates and review, \
             merge and summary and approve.",
        )
        .test_support()
        .flex()
        .flex_col()
        .gap(px(6.))
        .rounded(px(8.))
        .border_1()
        .border_color(theme::hairline())
        .bg(theme::well())
        .p(px(theme::scaled(10.)))
        .child(
            div()
                .id("flow-new-run-help-title")
                .debug_selector(|| "flow-new-run-help-title".into())
                .role(Role::Group)
                .aria_label("How runs work")
                .test_support()
                .text_size(px(theme::font_label()))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(theme::text())
                .child("How runs work"),
        );
    for (key, heading, detail) in HOW_RUNS_WORK_STEPS {
        let selector = format!("flow-new-run-help-step-{key}");
        panel = panel.child(
            div()
                .id(SharedString::from(format!("flow-new-run-help-step-{key}")))
                .debug_selector({
                    let selector = selector.clone();
                    move || selector.clone()
                })
                .test_support()
                .flex()
                .flex_col()
                .gap(px(1.))
                .role(Role::Group)
                .aria_label(heading)
                .child(
                    div()
                        .text_size(px(theme::font_sub()))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(theme::text_dim())
                        .child(heading),
                )
                .child(
                    div()
                        .text_size(px(theme::font_micro()))
                        .line_height(relative(1.45))
                        .text_color(theme::text_muted())
                        .child(detail),
                ),
        );
    }
    panel.into_any_element()
}

/// The empty-state checklist: what still stands between the form and a first
/// run. Every row is live form state, never a hard-coded checkmark.
pub(crate) fn first_run_checklist(state: ChecklistState) -> AnyElement {
    let mut panel = div()
        .id("flow-new-run-checklist")
        .debug_selector(|| "flow-new-run-checklist".into())
        .role(Role::Status)
        .aria_label("First run checklist")
        .test_support()
        .flex()
        .flex_col()
        .gap(px(6.))
        .rounded(px(8.))
        .border_1()
        .border_color(theme::hairline())
        .bg(theme::panel())
        .p(px(theme::scaled(10.)))
        .child(
            div()
                .debug_selector(|| "flow-new-run-checklist-title".into())
                .text_size(px(theme::font_label()))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(theme::text())
                .child("First run checklist"),
        );
    for (key, text, done) in state.rows() {
        let selector = format!("flow-new-run-checklist-{key}");
        let marker = if done { "✓" } else { "○" };
        let accessible = format!("{marker} {text}");
        let accessible_selector = selector.clone();
        panel = panel.child(
            div()
                .id(SharedString::from(format!(
                    "flow-new-run-checklist-row-{key}"
                )))
                .debug_selector(move || accessible_selector.clone())
                .role(Role::Group)
                .aria_label(accessible)
                .test_support()
                .flex()
                .flex_row()
                .items_center()
                .gap(px(6.))
                .child(
                    div()
                        .flex_shrink_0()
                        .w(px(14.))
                        .text_size(px(theme::font_sub()))
                        .text_color(if done {
                            theme::accent_ink()
                        } else {
                            theme::text_muted()
                        })
                        .child(marker),
                )
                .child(
                    div()
                        .min_w_0()
                        .text_size(px(theme::font_sub()))
                        .text_color(if done {
                            theme::text_dim()
                        } else {
                            theme::text()
                        })
                        .child(text),
                ),
        );
    }
    panel.into_any_element()
}
