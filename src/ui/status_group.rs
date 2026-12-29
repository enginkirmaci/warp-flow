//! The title bar's global lane-status group and the `Run statuses` popover.
//!
//! One compact control after the search area carries exactly one word: the
//! attention entry, `2 needs you` (Waiting + Blocked as one count), in the
//! attention hue, because "how many and which number is the one that needs
//! me" is unanswerable from a column of icons. The board's lane words stay
//! `Waiting on you` and `Blocked`; the entry replaces both lane icons so the
//! same run is never counted twice. Every other non-empty lane keeps an icon
//! and a count in workflow order, with no individual backgrounds, and each
//! carries its own tooltip and accessible name. The icons take their lane
//! hues and Running spins under the family's reduced-motion rule. The worded
//! entry reads the window's one attention number, the rail pip's, and every
//! count is of the active (non-archived) scanned runs: they are the same on
//! every section and independent of the chosen scope, filter, query or open
//! run. Zero active runs hide the group.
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
    Anchor, AnyElement, Bounds, Context, FontWeight, KeyDownEvent, MouseButton, Pixels,
    SharedString, Subscription, Window, anchored, deferred, div, point, px,
};
use gpui_kit::TestSupportExt as _;
use gpui_kit::base::ElementExt as _;
use warpui_kit_core::tooltip::tooltip_text;
use warpui_kit_core::{A11y as _, controls, icon, motion};

use crate::store::{Column, Run, RunKey, ScopeCounts};
use crate::theme;
use crate::ui::board_model::card_meta;
use crate::ui::copy;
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
    /// Whether the popover's roving list currently holds keyboard focus. The
    /// cursor row draws the full accent wash only while this is true.
    list_focused: bool,
    /// The focus/blur listeners on `status_list_focus`, registered once and
    /// kept alive for the window's lifetime.
    list_focus_tracking: bool,
    list_focus_subscriptions: Vec<Subscription>,
    /// Explicit tab stop for the close button, so Tab/Shift+Tab between it and
    /// the roving list visits both without relying on implicit handle order.
    close_focus: std::cell::RefCell<Option<gpui::FocusHandle>>,
}

impl FlowApp {
    /// The close button's explicit focus handle, for keyboard probes.
    #[doc(hidden)]
    pub fn status_close_focus_for_probe(&self) -> gpui::FocusHandle {
        self.status
            .close_focus
            .borrow_mut()
            .get_or_insert_with(|| {
                // Constructed lazily without App access only via cx paths; fall back
                // is never used because render creates it first.
                unreachable!("popover was not rendered before reading close focus")
            })
            .clone()
    }
    /// The title bar's one lane-status control, or `None` when no runs exist.
    ///
    /// The caller places it after the search area; the group itself does not
    /// depend on the section, scope, filter or query.
    pub(crate) fn render_status_group(
        &self,
        compact: bool,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        let scope = ScopeCounts::from_runs(self.active_runs(), 0);
        let counts: Vec<(Column, usize)> = Column::ALL
            .into_iter()
            .map(|column| {
                (
                    column,
                    match column {
                        Column::Triage => scope.triage,
                        Column::Ready => scope.ready,
                        Column::Running => scope.running,
                        Column::Waiting => scope.waiting,
                        Column::Blocked => scope.blocked,
                        Column::Paused => scope.paused,
                        Column::Merged => scope.landed,
                    },
                )
            })
            .filter(|(_, count)| *count > 0)
            .collect();
        if counts.is_empty() {
            return None;
        }
        // One reading of attention: the worded entry, the rail pip and the OS
        // title all ask the window for the same number.
        let attention = scope.attention;

        let open = self.status.open;
        let label = status_group_label(&counts, &scope);
        let tip = status_group_tooltip(&scope);
        let anchor = Rc::clone(&self.status.anchor);
        let mut group = div()
            .id("flow-status-group")
            .debug_selector(|| "flow-status-group".into())
            .a11y_button(label)
            .aria_expanded(open)
            .test_support()
            .track_focus(&self.status_focus)
            .tab_index(0)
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
            .focus_visible(|style| style.bg(theme::raised()))
            .tooltip(tooltip_text(tip))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_prepaint(move |bounds, _, _| {
                *anchor.borrow_mut() = Some(bounds);
            })
            .on_click(cx.listener(move |this, _, window, cx| {
                // The popover's own mouse-down-out has already closed it when
                // the second press lands, so use the state this frame drew.
                this.ensure_status_list_focus_tracking(window, cx);
                this.set_status_open(!open, cx);
            }))
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                if matches!(event.keystroke.key.as_str(), "enter" | "space" | " ") {
                    let open = this.status.open;
                    if open {
                        this.set_status_open(false, cx);
                        window.focus(&this.status_focus, cx);
                    } else {
                        this.set_status_open(true, cx);
                        this.focus_status_list(window, cx);
                    }
                    cx.stop_propagation();
                } else if event.keystroke.key.as_str() == "down" && !this.status.open {
                    this.set_status_open(true, cx);
                    this.focus_status_list(window, cx);
                    cx.stop_propagation();
                }
            }));
        // One label, on the attention entry: it leads the group, and every
        // other non-empty lane stays an icon and a count in workflow order.
        // The entry replaces both attention lane icons (Waiting on you and
        // Blocked) rather than sitting beside them, so those runs are never
        // counted or shown twice.
        if attention > 0 {
            group = group.child(attention_entry(attention, &scope));
        }
        if compact {
            // Narrow title bar: the aggregate is the whole control when there
            // is attention; otherwise a quiet run total stands in for the
            // lane icons. The popover still lists every lane and run.
            if attention == 0 {
                group = group.child(compact_total(scope.total));
            }
        } else {
            for (column, count) in &counts {
                if column.is_attention() && attention > 0 {
                    continue;
                }
                group = group.child(lane_count_item(*column, *count));
            }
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
        if open {
            *self.status_cursor.borrow_mut() = 0;
        } else {
            self.status.list_focused = false;
        }
        self.status.open = open;
        cx.notify();
    }

    /// Move keyboard focus onto the popover's roving list with its cursor on
    /// the first listed run, so `Down` and `Enter` act on rows right away.
    fn focus_status_list(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.ensure_status_list_focus_tracking(window, cx);
        if self.active_runs().next().is_none() {
            return;
        }
        *self.status_cursor.borrow_mut() = 0;
        window.focus(&self.status_list_focus, cx);
        self.status.list_focused = true;
        cx.notify();
    }

    /// Observe `status_list_focus` focus and blur once, storing the
    /// subscriptions on [`StatusState`] so the cursor wash follows focus.
    fn ensure_status_list_focus_tracking(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.status.list_focus_tracking {
            return;
        }
        self.status.list_focus_tracking = true;
        let focus_sub = cx.on_focus(&self.status_list_focus, window, |this, _, cx| {
            this.status.list_focused = true;
            cx.notify();
        });
        let blur_sub = cx.on_blur(&self.status_list_focus, window, |this, _, cx| {
            this.status.list_focused = false;
            cx.notify();
        });
        self.status.list_focus_subscriptions = vec![focus_sub, blur_sub];
    }

    /// Every run the popover lists, in draw order: lane sections in workflow
    /// order and each lane's runs in scan order. The roving cursor walks this
    /// list, so the drawn rows and the keys cannot disagree.
    fn status_row_keys(&self) -> Vec<RunKey> {
        let mut keys = Vec::new();
        for column in Column::ALL {
            keys.extend(
                self.active_runs()
                    .filter(|run| run.column == column)
                    .map(|run| run.key.clone()),
            );
        }
        keys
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
            .role(gpui::Role::Group)
            .aria_label("Runs by status")
            .track_focus(&self.status_list_focus)
            .tab_index(0)
            .focus_visible(|style| style.bg(theme::raised()))
            .flex()
            .flex_col()
            .max_h(px(theme::scaled(POPOVER_MAX_HEIGHT)))
            .overflow_y_scroll()
            .on_key_down(cx.listener(|this, event: &gpui::KeyDownEvent, window, cx| {
                let keys = this.status_row_keys();
                if keys.is_empty() {
                    return;
                }
                let key = event.keystroke.key.as_str();
                let cursor = (*this.status_cursor.borrow()).min(keys.len() - 1);
                let next = status_cursor_step(key, cursor, keys.len());
                if let Some(next) = next {
                    if next != cursor {
                        *this.status_cursor.borrow_mut() = next;
                        cx.notify();
                    }
                    cx.stop_propagation();
                    return;
                }
                if matches!(key, "enter" | "space" | " ") {
                    let run = keys[cursor].clone();
                    this.set_status_open(false, cx);
                    this.open_run(run, window, cx);
                    cx.stop_propagation();
                }
            }));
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
        let close_focus = self
            .status
            .close_focus
            .borrow_mut()
            .get_or_insert_with(|| cx.focus_handle().tab_stop(true))
            .clone();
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
            .child(status_close_button(close_focus, cx))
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
        let click_key = run.key.clone();
        let is_cursor = {
            let keys = self.status_row_keys();
            let cursor = (*self.status_cursor.borrow()).min(keys.len().saturating_sub(1));
            keys.get(cursor).is_some_and(|key| key == &run.key)
        };
        let highlight_cursor = cursor_row_highlighted(is_cursor, self.status.list_focused);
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
            .when(highlight_cursor, |row| row.bg(theme::accent_soft()))
            .hover(|style| style.bg(theme::raised()))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(cx.listener(move |this, _, window, cx| {
                this.set_status_open(false, cx);
                this.open_run(click_key.clone(), window, cx);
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

/// The colour the attention entry and the rail pip draw the attention number
/// in: one constant, so the bar, the pip and the OS title's phrase are one
/// hue rather than three literals that happen to match today.
pub(crate) const ATTENTION_HUE: gpui::Rgba = theme::CHANGES;

/// The weight the attention entry carries: the group paints it heavier than
/// the icon entries, so the one word on the bar reads as a word.
pub(crate) const ATTENTION_WEIGHT: FontWeight = FontWeight::SEMIBOLD;

/// The attention number in the one approved concept: `2 needs you`, the same
/// phrase the board's filter and the Runs list sentence use. Waiting and
/// Blocked are one population here; the board's own lane words stay.
pub fn attention_phrase(attention: usize) -> String {
    copy::needs_you(attention)
}

/// The hue one of the group's entries is drawn in: the lane hue for an icon
/// entry, and the attention hue for the worded one. One table, so a probe (and
/// the person) can read which entry is the alarm without trusting a literal.
pub fn group_entry_hue(column: Column) -> gpui::Rgba {
    if column.is_attention() {
        ATTENTION_HUE
    } else {
        state_hue(column)
    }
}

/// The group's one worded entry: `2 needs you` in the attention hue, at
/// semibold, in the same row height as the icon entries after it. The colour
/// is the hue the rail pip shows the same number in; the breakdown into the
/// two lane words lives in the tooltip and the accessible name instead of a
/// second count on the bar.
fn attention_entry(attention: usize, scope: &ScopeCounts) -> AnyElement {
    let text = attention_phrase(attention);
    let breakdown = format!("{attention} needs you: {}", attention_breakdown(scope));
    div()
        .id(SharedString::from("flow-status-attention"))
        .debug_selector(|| "flow-status-attention".into())
        .role(gpui::Role::Status)
        .aria_label(breakdown)
        .test_support()
        .flex()
        .items_center()
        .flex_shrink_0()
        .text_color(group_entry_hue(Column::Waiting))
        .font_weight(ATTENTION_WEIGHT)
        .child(text)
        .into_any_element()
}

/// The compact title bar's quiet stand-in when no run needs a person: the
/// active run total, so the statuses popover still has a visible trigger.
fn compact_total(total: usize) -> AnyElement {
    div()
        .id(SharedString::from("flow-status-total"))
        .debug_selector(|| "flow-status-total".into())
        .test_support()
        .flex()
        .items_center()
        .gap(px(4.))
        .flex_shrink_0()
        .child(icon(
            "icons/icon-list.svg",
            px(theme::icon_tiny()),
            theme::text_muted(),
        ))
        .child(
            div()
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(theme::text_muted())
                .child(plural(total, "run")),
        )
        .into_any_element()
}

/// One lane's compact group item: the lane icon in its hue and the count. No
/// visible label and no individual background; the icon carries the hue and
/// the lane's word lives in its tooltip and accessible name.
fn lane_count_item(column: Column, count: usize) -> AnyElement {
    let hue = group_entry_hue(column);
    let selector = format!("flow-status-item-{}", column.key());
    let id = format!("flow-status-item-{}", column.key());
    let label = format!("{}: {}", column.label(), plural(count, "run"));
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
        .id(SharedString::from(id))
        .debug_selector(move || selector.clone())
        .role(gpui::Role::Status)
        .aria_label(label.clone())
        .tooltip(tooltip_text(label))
        .test_support()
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
fn status_close_button(close_focus: gpui::FocusHandle, cx: &mut Context<FlowApp>) -> AnyElement {
    div()
        .id("flow-status-close")
        .debug_selector(|| "flow-status-close".into())
        .track_focus(&close_focus)
        .a11y_button("Close the run statuses list")
        .test_support()
        .tab_index(0)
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
        .focus_visible(|style| style.bg(theme::raised()))
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .on_click(cx.listener(|this, _, window, cx| {
            this.set_status_open(false, cx);
            cx.defer_in(window, |this, window, cx| {
                window.focus(&this.status_focus, cx);
            });
        }))
        .on_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
            if matches!(event.keystroke.key.as_str(), "enter" | "space" | " ") {
                window.prevent_default();
                cx.stop_propagation();
                this.set_status_open(false, cx);
                cx.defer_in(window, |this, window, cx| {
                    window.focus(&this.status_focus, cx);
                });
            }
        }))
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

/// The accessible name of the group: the one attention total (with its
/// Waiting/Blocked breakdown) and the remaining lanes, in workflow order.
fn status_group_label(counts: &[(Column, usize)], scope: &ScopeCounts) -> String {
    let mut parts: Vec<String> = Vec::new();
    if scope.attention > 0 {
        parts.push(format!(
            "{} ({})",
            copy::needs_you(scope.attention),
            attention_breakdown(scope)
        ));
    }
    parts.extend(
        counts
            .iter()
            .filter(|(column, _)| !(column.is_attention() && scope.attention > 0))
            .map(|(column, count)| format!("{count} {}", column.state_word())),
    );
    format!("Run statuses: {}. Open the list.", parts.join(", "))
}

/// The title bar tooltip: the one attention total broken into its two lane
/// words, or the lane counts when nobody needs a person.
fn status_group_tooltip(scope: &ScopeCounts) -> String {
    if scope.attention > 0 {
        format!(
            "Run statuses — {} ({}); open the list",
            copy::needs_you(scope.attention),
            attention_breakdown(scope)
        )
    } else {
        "Run statuses — open the list".to_owned()
    }
}

/// The Waiting/Blocked split of the attention total, with only the non-zero
/// lanes named: `1 blocked`, `2 waiting on you`, or `1 waiting on you,
/// 1 blocked` when both are present.
fn attention_breakdown(scope: &ScopeCounts) -> String {
    match (scope.waiting, scope.blocked) {
        (waiting, 0) => format!("{waiting} waiting on you"),
        (0, blocked) => format!("{blocked} blocked"),
        (waiting, blocked) => format!("{waiting} waiting on you, {blocked} blocked"),
    }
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

/// The next cursor index for one list navigation key, or `None` when the key
/// is not a cursor movement.
fn status_cursor_step(key: &str, cursor: usize, len: usize) -> Option<usize> {
    if len == 0 {
        return None;
    }
    let cursor = cursor.min(len - 1);
    match key {
        "down" | "right" => Some((cursor + 1).min(len - 1)),
        "up" | "left" => Some(cursor.saturating_sub(1)),
        "home" => Some(0),
        "end" => Some(len - 1),
        _ => None,
    }
}

/// The cursor's row takes the accent wash only while the list itself has
/// keyboard focus; an unfocused list shows no stray selected row.
fn cursor_row_highlighted(is_cursor: bool, list_focused: bool) -> bool {
    is_cursor && list_focused
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cursor_steps_clamp_and_skip_non_navigation_keys() {
        assert_eq!(status_cursor_step("down", 0, 3), Some(1));
        assert_eq!(status_cursor_step("down", 2, 3), Some(2));
        assert_eq!(status_cursor_step("up", 0, 3), Some(0));
        assert_eq!(status_cursor_step("up", 2, 3), Some(1));
        assert_eq!(status_cursor_step("home", 2, 3), Some(0));
        assert_eq!(status_cursor_step("end", 0, 3), Some(2));
        assert_eq!(status_cursor_step("enter", 1, 3), None);
        assert_eq!(status_cursor_step("down", 0, 0), None);
    }

    #[test]
    fn cursor_wash_requires_both_cursor_and_list_focus() {
        assert!(cursor_row_highlighted(true, true));
        assert!(!cursor_row_highlighted(true, false));
        assert!(!cursor_row_highlighted(false, true));
    }

    #[test]
    fn group_entry_hue_uses_attention_hue_only_for_attention_lanes() {
        assert_eq!(group_entry_hue(Column::Waiting), ATTENTION_HUE);
        assert_eq!(group_entry_hue(Column::Blocked), ATTENTION_HUE);
        for column in Column::ALL.into_iter().filter(|c| !c.is_attention()) {
            assert_eq!(group_entry_hue(column), state_hue(column));
        }
    }
}
