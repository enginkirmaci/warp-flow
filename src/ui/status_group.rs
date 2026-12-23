//! The title bar's global lane-status group and the `Run statuses` popover.
//!
//! One compact control after the search area shows an icon and count for every
//! non-empty lane in workflow order, with no lane labels and no individual
//! backgrounds. The icons take their lane hues and Running spins under the
//! family's reduced-motion rule. The counts are `Snapshot::lane_counts`, the
//! full scan's counts: they are the same on every section and independent of
//! the chosen scope, filter, query or open run. Zero runs hide the group.
//!
//! Activating the group opens one anchored popover, not a second window or
//! overlay component: a titled header with the total runs and repositories,
//! one section per non-empty lane in workflow order, and each lane's real runs
//! with their title, `repo · step · task` (or state fallback) and age. Choosing
//! a row opens that run through the window's normal seam, so the Runs list is
//! retained and history is pushed. The popover closes on ×, Esc, a second
//! activation, a click outside, or any navigation; nothing is written to disk.

use std::cell::RefCell;
use std::rc::Rc;

use gpui::prelude::*;
use gpui::{
    Anchor, AnyElement, Bounds, Context, FontWeight, MouseButton, Pixels, SharedString, anchored,
    deferred, div, point, px,
};
use gpui_kit::TestSupportExt as _;
use gpui_kit::base::ElementExt as _;
use warpui_kit_core::tooltip::tooltip_text;
use warpui_kit_core::{A11y as _, controls, icon, motion};

use crate::store::{Column, Run};
use crate::theme;
use crate::ui::board_model::card_meta;
use crate::ui::plural;
use crate::ui::runs::{state_hue, state_icon};
use crate::ui::window::{FlowApp, repo_label};

const STATUS_HEIGHT: f32 = 30.;
const POPOVER_WIDTH: f32 = 420.;
const POPOVER_MAX_HEIGHT: f32 = 680.;

/// The status group's memory-only state.
///
/// `open` is the one popover state; `anchor` is where the group painted last
/// frame, recorded by its prepaint so the deferred popover can sit under it.
/// Neither is persisted, and neither belongs to the history snapshot.
#[derive(Default)]
pub(crate) struct StatusState {
    pub(crate) open: bool,
    anchor: Rc<RefCell<Option<Bounds<Pixels>>>>,
}

impl FlowApp {
    /// The title bar's one lane-status control, or `None` when no runs exist.
    ///
    /// The caller places it after the search area; the group itself does not
    /// depend on the section, scope, filter or query.
    pub(crate) fn render_status_group(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let counts: Vec<(Column, usize)> = Column::ALL
            .into_iter()
            .map(|column| {
                (
                    column,
                    self.active_runs()
                        .filter(|run| run.column == column)
                        .count(),
                )
            })
            .filter(|(_, count)| *count > 0)
            .collect();
        if counts.is_empty() {
            return None;
        }

        let open = self.status.open;
        let label = status_group_label(&counts);
        let anchor = Rc::clone(&self.status.anchor);
        let mut group = div()
            .id("flow-status-group")
            .debug_selector(|| "flow-status-group".into())
            .a11y_button(label)
            .aria_expanded(open)
            .test_support()
            .occlude()
            .cursor_pointer()
            .flex_shrink_0()
            .flex()
            .items_center()
            .gap(px(10.))
            .h(px(theme::scaled(STATUS_HEIGHT)))
            .px(px(10.))
            .rounded_full()
            .bg(if open {
                theme::raised()
            } else {
                theme::panel()
            })
            .text_size(px(theme::font_micro()))
            .font_weight(FontWeight::MEDIUM)
            .text_color(theme::text_muted())
            .whitespace_nowrap()
            .hover(|style| style.bg(theme::raised()))
            .tooltip(tooltip_text("Run statuses — open the list"))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_prepaint(move |bounds, _, _| {
                *anchor.borrow_mut() = Some(bounds);
            })
            .on_click(cx.listener(move |this, _, _, cx| {
                // The popover's own mouse-down-out has already closed it when
                // the second press lands, so use the state this frame drew.
                this.set_status_open(!open, cx);
            }));
        for (column, count) in &counts {
            group = group.child(lane_count_item(*column, *count));
        }

        let mut slot = div()
            .debug_selector(|| "flow-status-slot".into())
            .relative()
            .flex_shrink_0()
            .flex()
            .items_center()
            .child(group);
        if open && let Some(anchor) = *self.status.anchor.borrow() {
            slot = slot.child(
                deferred(
                    anchored()
                        .anchor(Anchor::TopRight)
                        .position(point(
                            anchor.right(),
                            anchor.bottom() + px(theme::scaled(4.)),
                        ))
                        .snap_to_window_with_margin(px(theme::scaled(8.)))
                        .child(self.render_status_popover(cx)),
                )
                .with_priority(1),
            );
        }
        Some(slot.into_any_element())
    }

    /// Open or close the Run statuses popover. Opening is refused when the scan
    /// holds no runs, the one case that also hides the control.
    pub(crate) fn set_status_open(&mut self, open: bool, cx: &mut Context<Self>) {
        if open && self.active_runs().next().is_none() {
            return;
        }
        if self.status.open == open {
            return;
        }
        self.status.open = open;
        cx.notify();
    }

    /// The annotated popover under the group: header, sections and rows.
    fn render_status_popover(&self, cx: &mut Context<Self>) -> AnyElement {
        let total_runs = self.active_runs().count();
        let repositories = self.active_repos().count();
        let count = status_header_count(total_runs, repositories);
        let mut card = controls::popover_card()
            .id("flow-status-popover")
            .debug_selector(|| "flow-status-popover".into())
            .role(gpui::Role::Dialog)
            .aria_label(format!("Run statuses — {count}"))
            .test_support()
            .w(px(theme::scaled(POPOVER_WIDTH)))
            .p(px(0.))
            .occlude()
            .flex()
            .flex_col()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_mouse_down_out(cx.listener(|this, event: &gpui::MouseDownEvent, _, cx| {
                // A press on the group itself is the toggle's second
                // activation, not a click outside: let the group's click
                // close the popover.
                if this
                    .status
                    .anchor
                    .borrow()
                    .is_some_and(|anchor| anchor.contains(&event.position))
                {
                    return;
                }
                this.set_status_open(false, cx);
            }));

        card = card.child(self.render_status_popover_head(count, cx));
        let mut list = div()
            .id("flow-status-list")
            .debug_selector(|| "flow-status-list".into())
            .flex()
            .flex_col()
            .max_h(px(theme::scaled(POPOVER_MAX_HEIGHT)))
            .overflow_y_scroll();
        let mut first = true;
        for column in Column::ALL {
            let runs: Vec<&Run> = self
                .active_runs()
                .filter(|run| run.column == column)
                .collect();
            if runs.is_empty() {
                continue;
            }
            list = list.child(self.render_status_section(column, &runs, first, cx));
            first = false;
        }
        card = card.child(list);
        card = card.child(status_footer());
        card.into_any_element()
    }

    /// The popover's header: its title, the total runs and repositories, and
    /// the × that closes it.
    fn render_status_popover_head(&self, count: String, cx: &mut Context<Self>) -> AnyElement {
        div()
            .debug_selector(|| "flow-status-head".into())
            .flex()
            .items_center()
            .gap(px(8.))
            .min_h(px(theme::scaled(44.)))
            .pl(px(14.))
            .pr(px(8.))
            .py(px(6.))
            .border_b_1()
            .border_color(theme::hairline())
            .child(
                div()
                    .debug_selector(|| "flow-status-title".into())
                    .text_size(px(theme::font_brand()))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(theme::text())
                    .child("Run statuses"),
            )
            .child(
                div()
                    .id("flow-status-count")
                    .debug_selector(|| "flow-status-count".into())
                    .role(gpui::Role::Status)
                    .aria_label(count.clone())
                    .test_support()
                    .text_size(px(theme::font_micro()))
                    .text_color(theme::text_muted())
                    .child(count),
            )
            .child(div().flex_1())
            .child(status_close_button(cx))
            .into_any_element()
    }

    /// One lane section: its heading and count, then that lane's real runs.
    fn render_status_section(
        &self,
        column: Column,
        runs: &[&Run],
        first: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let hue = state_hue(column);
        let tone = if matches!(column, Column::Triage | Column::Ready | Column::Paused) {
            theme::text_dim()
        } else {
            hue
        };
        let section_selector = format!("flow-status-section-{}", column.key());
        let head_selector = format!("flow-status-head-{}", column.key());
        let count_selector = format!("flow-status-count-{}", column.key());
        let heading = format!("{}: {}", column.label(), runs.len());
        let mut section = div()
            .debug_selector(move || section_selector.clone())
            .flex()
            .flex_col();
        if !first {
            section = section.border_t_1().border_color(theme::hairline());
        }
        section = section.child(
            div()
                .id(SharedString::from(head_selector.clone()))
                .debug_selector(move || head_selector.clone())
                .role(gpui::Role::Heading)
                .aria_label(heading)
                .test_support()
                .flex()
                .items_center()
                .gap(px(7.))
                .px(px(14.))
                .pt(px(6.))
                .pb(px(2.))
                .child(lane_icon(column, "flow-status-section-spinner"))
                .child(
                    div()
                        .text_size(px(theme::font_micro()))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(tone)
                        .child(column.label()),
                )
                .child(div().flex_1())
                .child(
                    div()
                        .debug_selector(move || count_selector.clone())
                        .text_size(px(theme::font_micro()))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(theme::text_muted())
                        .child(format!("{}", runs.len())),
                ),
        );
        for run in runs {
            section = section.child(self.render_status_run(column, run, cx));
        }
        section.into_any_element()
    }

    /// One run row: its title, `repo · step · task` or state fallback, and age.
    fn render_status_run(&self, column: Column, run: &Run, cx: &mut Context<Self>) -> AnyElement {
        let repo = repo_label(&run.key.repo);
        let meta = format!("{repo} · {}", card_meta(run).text);
        let age = run.age().unwrap_or_else(|| "—".to_owned());
        let label = format!(
            "Open run: {}, {}, {}, {}",
            run.title,
            column.label(),
            meta,
            age
        );
        let selector = format!("flow-status-run-{repo}-{}", run.key.id);
        let key = run.key.clone();
        div()
            .id(SharedString::from(selector.clone()))
            .debug_selector(move || selector.clone())
            .a11y_button(label)
            .test_support()
            .occlude()
            .cursor_pointer()
            .flex()
            .items_start()
            .gap(px(9.))
            .w_full()
            .pl(px(32.))
            .pr(px(14.))
            .py(px(5.))
            .hover(|style| style.bg(theme::raised()))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(cx.listener(move |this, _, window, cx| {
                this.set_status_open(false, cx);
                this.open_run(key.clone(), window, cx);
            }))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .gap(px(1.))
                    .child(
                        div()
                            .truncate()
                            .text_size(px(theme::font_meta()))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(theme::text())
                            .child(run.title.clone()),
                    )
                    .child(
                        div()
                            .truncate()
                            .text_size(px(theme::font_micro()))
                            .text_color(theme::text_muted())
                            .child(meta),
                    ),
            )
            .child(
                div()
                    .flex_shrink_0()
                    .mt(px(2.))
                    .text_size(px(theme::font_micro()))
                    .text_color(theme::text_muted())
                    .child(age),
            )
            .into_any_element()
    }
}

/// One lane's compact group item: the lane icon in its hue and the count. No
/// label and no individual background; the icon carries the hue.
fn lane_count_item(column: Column, count: usize) -> AnyElement {
    let hue = state_hue(column);
    let selector = format!("flow-status-item-{}", column.key());
    let glyph = if column == Column::Running {
        motion::spinner(
            "flow-status-group-spinner",
            state_icon(column),
            px(theme::icon_tiny()),
            hue,
        )
    } else {
        icon(state_icon(column), px(theme::icon_tiny()), hue).into_any_element()
    };
    div()
        .debug_selector(move || selector.clone())
        .flex()
        .items_center()
        .gap(px(4.))
        .child(glyph)
        .child(
            div()
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(hue)
                .child(format!("{count}")),
        )
        .into_any_element()
}

/// The lane's mark at the status-section size. Running is the one lane that
/// spins, under the family's reduced-motion rule.
fn lane_icon(column: Column, spinner_id: &'static str) -> AnyElement {
    let hue = state_hue(column);
    if column == Column::Running {
        motion::spinner(spinner_id, state_icon(column), px(theme::icon_tiny()), hue)
    } else {
        icon(state_icon(column), px(theme::icon_tiny()), hue).into_any_element()
    }
}

/// The popover's ×: the one close button, named for a screen reader.
fn status_close_button(cx: &mut Context<FlowApp>) -> AnyElement {
    div()
        .id("flow-status-close")
        .debug_selector(|| "flow-status-close".into())
        .a11y_button("Close the run statuses list")
        .test_support()
        .occlude()
        .cursor_pointer()
        .flex_shrink_0()
        .w(px(theme::scaled(28.)))
        .h(px(theme::scaled(28.)))
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(6.))
        .hover(|style| style.bg(theme::raised()))
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .on_click(cx.listener(|this, _, _, cx| this.set_status_open(false, cx)))
        .child(icon(
            "icons/icon-close.svg",
            px(theme::icon_small()),
            theme::text_muted(),
        ))
        .into_any_element()
}

/// The popover's one-line note: what a row does, and why the counts stay put.
fn status_footer() -> AnyElement {
    div()
        .debug_selector(|| "flow-status-foot".into())
        .flex()
        .items_start()
        .gap(px(7.))
        .px(px(14.))
        .pt(px(9.))
        .pb(px(10.))
        .border_t_1()
        .border_color(theme::hairline())
        .text_size(px(theme::font_micro()))
        .text_color(theme::text_muted())
        .child(icon(
            "icons/icon-info.svg",
            px(theme::icon_tiny()),
            theme::text_muted(),
        ))
        .child(
            "Choose a run to open it. The bar follows every run, whatever section, \
             scope or filter is on screen.",
        )
        .into_any_element()
}

/// The accessible name of the group: the counts, in workflow order.
fn status_group_label(counts: &[(Column, usize)]) -> String {
    let parts: Vec<String> = counts
        .iter()
        .map(|(column, count)| format!("{count} {}", column.state_word()))
        .collect();
    format!("Run statuses: {}. Open the list.", parts.join(", "))
}

/// The header count: `N runs · M repositories`.
fn status_header_count(runs: usize, repositories: usize) -> String {
    let repositories = if repositories == 1 {
        "1 repository".to_owned()
    } else {
        format!("{repositories} repositories")
    };
    format!("{} · {repositories}", plural(runs, "run"))
}
