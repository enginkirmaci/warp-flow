//! The Runs board: seven workflow-ordered lanes read across repository rows.
//!
//! The board fills the Runs section's detail pane and renders only the rows and
//! cards [`crate::ui::board_model`] computes from the real scan, the selected
//! repository scope, the filter and the window's query. Each row is one
//! repository with at least one visible card in snapshot order. The repository
//! column stays pinned to the board's left edge while the lane header row and
//! the cells scroll horizontally together; the rows hug their tallest cell and
//! the stage stays top-aligned.
//!
//! Lanes are 226 px at their minimum with 210 px cards and a 160 px repository
//! column. Only the two states that need a person take an inset attention edge:
//! Waiting on you takes `changes`, Blocked takes `danger`. Running cards carry
//! the kit's motion progress line, which stands still under reduced motion.
//! There are no vertical cell rules, header bands or card outlines.
//!
//! The board owns its keyboard cursor: Left/Right walk the cards of one row,
//! Up/Down walk one lane across rows, skipping empty cells; Home/End go to the
//! board's first and last card and Enter opens the card under the cursor. Tab
//! and Shift+Tab hand the focus between the Runs list and the board. Opening a
//! card opens its run; the repository name opens Repos; the star toggles the
//! persisted favorite.

use std::path::PathBuf;
use std::rc::Rc;

use gpui::prelude::*;
use gpui::{
    Anchor, AnyElement, ClipboardItem, Context, FontWeight, KeyDownEvent, MouseButton, Pixels,
    SharedString, Window, anchored, deferred, div, point, px, relative,
};
use gpui_kit::TestSupportExt as _;
use warpui_kit_core::A11y as _;
use warpui_kit_core::list_nav::{self, ListKey};
use warpui_kit_core::pane_nav;
use warpui_kit_core::tooltip::tooltip_text;
use warpui_kit_core::{controls, icon, motion};

use crate::host::Phase;
use crate::store::{Column, Run, RunFilter, RunKey, RunState};
use crate::theme;
use crate::ui::actions;
use crate::ui::board_model::{
    Board, BoardCard, BoardRow, EmptyReason, board_lanes, board_lens, scope_name,
};
use crate::ui::plural;
use crate::ui::runs::state_hue;
use crate::ui::screens::Screen;
use crate::ui::window::{BoardCardMenuState, FlowApp, PAGE, Section, repo_label};

/// The narrowest a lane may be.
pub(crate) const LANE_MIN_WIDTH: f32 = 226.;
/// A card's width at the minimum lane (226 - 2 × 8 padding).
pub(crate) const CARD_MIN_WIDTH: f32 = 210.;
/// The sticky repository column, and the corner over the lane header.
pub(crate) const REPO_COLUMN_WIDTH: f32 = 160.;
/// The horizontal inset of a cell; a card fills the lane less this on each side.
const CELL_PAD: f32 = 8.;
/// The filter menu's width and its row height.
const FILTER_MENU_WIDTH: f32 = 200.;
const MENU_ROW_HEIGHT: f32 = 32.;

/// The id of a driving card's status span: one element across the driving and
/// quiet branches, so a probe or an accessibility lookup keeps its identity.
fn status_id(key: &RunKey) -> String {
    format!("flow-run-status-{}-{}", repo_label(&key.repo), key.id)
}

/// The spinner's animation id inside that span. It names the run, not the
/// card's position: a constant would make every driving card in one frame share
/// one animated node.
fn spinner_id(key: &RunKey) -> String {
    format!("flow-run-row-spinner-{}-{}", repo_label(&key.repo), key.id)
}

fn running_line_id(key: &RunKey) -> String {
    format!(
        "flow-card-running-line-{}-{}",
        repo_label(&key.repo),
        key.id
    )
}

impl FlowApp {
    /// The board in the Runs detail pane, rendered from the pure board model.
    pub(crate) fn render_board(&self, window: &Window, cx: &mut Context<Self>) -> AnyElement {
        let scope_title = self
            .selected_repo
            .as_deref()
            .map(|path| {
                self.snapshot
                    .repo(path)
                    .map(|repo| repo.name.clone())
                    .unwrap_or_else(|| scope_name(path))
            })
            .unwrap_or_else(|| "All Repos".to_owned());
        let lanes = board_lanes(self.attention_first);
        let model = board_lens(
            &self.snapshot,
            self.selected_repo.as_deref(),
            self.filter,
            self.attention_first,
            &self.query,
            &self.settings.archived,
        );
        let focused = self.board_focus.is_focused(window);
        let cursor = self.cursor.clone().filter(|key| {
            model
                .rows
                .iter()
                .flat_map(|row| row.cells.iter().flatten())
                .any(|card| &card.run.key == key)
        });

        // The cells record where they painted their cards this frame for the
        // reveal; a card that left the view leaves no stale rectangle behind.
        self.card_bounds.borrow_mut().clear();

        // The sticky repository column is translated against the horizontal
        // scroll offset, so it stays at the board's left edge while the lane
        // header and cells move under it. Clamp to the laid-out range: wheel
        // events add to the handle's offset before prepaint clamps it, and an
        // unclamped render would pin the column to the overshoot instead of
        // the position the board actually paints at.
        let offset_x = self.board_scroll.offset().x;
        let max_offset_x = self.board_scroll.max_offset().x;
        let sticky_left = -offset_x.clamp(-max_offset_x, px(0.));
        let lane_counts: Vec<(Column, usize)> = lanes
            .iter()
            .map(|column| {
                let count = model.rows.iter().map(|row| row.cell(*column).len()).sum();
                (*column, count)
            })
            .collect();

        let mut root = div()
            .id("flow-board")
            .debug_selector(|| "flow-board".into())
            .flex()
            .flex_col()
            .flex_1()
            .min_w_0()
            .min_h_0()
            .bg(theme::panel())
            .track_focus(&self.board_focus)
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                this.handle_board_key(event, window, cx);
            }))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, window, cx| {
                    window.focus(&this.board_focus, cx);
                }),
            )
            .child(self.render_board_header(&scope_title, &model, cx));

        if let Some(reason) = model.empty.clone() {
            let message = reason.message();
            let mut empty = div()
                .id("flow-board-empty")
                .debug_selector(|| "flow-board-empty".into())
                .role(gpui::Role::Status)
                .aria_label(message.clone())
                .test_support()
                .flex()
                .items_center()
                .gap(px(10.))
                .px(px(theme::scaled(24.)))
                .pb(px(theme::scaled(16.)))
                .text_size(px(theme::font_body()))
                .text_color(theme::text_muted())
                .child(message);
            if reason == EmptyReason::NoAttention {
                // The default lens has nothing to show: say so and put the
                // one-step way to the full seven-lane board right beside the
                // sentence, so an empty attention board is never a dead end.
                empty = empty.child(
                    div()
                        .id("flow-board-empty-all-runs")
                        .debug_selector(|| "flow-board-empty-all-runs".into())
                        .a11y_button("Show all runs")
                        .test_support()
                        .track_focus(&self.empty_all_runs_focus)
                        .tab_index(0)
                        .cursor_pointer()
                        .h(px(theme::scaled(28.)))
                        .px(px(10.))
                        .rounded(px(6.))
                        .border_1()
                        .border_color(theme::line_strong())
                        .text_size(px(theme::font_control()))
                        .text_color(theme::text())
                        .hover(|style| style.bg(theme::raised()))
                        .focus_visible(|style| style.bg(theme::raised()))
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.set_filter(RunFilter::All, cx);
                        }))
                        .on_key_down(cx.listener(|this, event: &KeyDownEvent, _, cx| {
                            if matches!(event.keystroke.key.as_str(), "enter" | "space" | " ") {
                                this.set_filter(RunFilter::All, cx);
                                cx.stop_propagation();
                            }
                        }))
                        .child("Show all runs"),
                );
            }
            root = root.child(empty);
        }

        // One scroller moves the lane header row and every repository row on
        // both axes; the sticky column is corrected in each row and in the
        // header corner, so the header row scrolls with the cells.
        //
        // One grid: the header row and every data row are `w_full` rows inside
        // one content that is at least the displayed lanes' minimum width
        // wide, and each of them lays its repository spacer and its lanes out
        // with the one rule in [`lane_cell`]. A row can therefore never give a lane a
        // different width from the row above it, so a header's count stays over
        // the cards it counts even when the board overflows.
        let min_width = REPO_COLUMN_WIDTH + LANE_MIN_WIDTH * lanes.len() as f32;
        let mut content = div().flex().flex_col().w_full().min_w(px(min_width));

        let mut header_row = div()
            .debug_selector(|| "flow-board-lanes".into())
            .flex()
            .w_full()
            .border_b_1()
            .border_color(theme::hairline())
            .child(div().w(px(REPO_COLUMN_WIDTH)).flex_shrink_0());
        for (column, count) in &lane_counts {
            header_row = header_row.child(render_lane_header(*column, *count));
        }
        header_row = header_row.child(corner_cell(sticky_left));
        content = content.child(header_row);

        for row in &model.rows {
            content =
                content.child(self.render_board_row(row, lanes, &cursor, focused, sticky_left, cx));
        }

        let scroller = div()
            .id("flow-board-scroll")
            .debug_selector(|| "flow-board-scroll".into())
            .flex()
            .flex_col()
            .flex_1()
            .min_w_0()
            .min_h_0()
            .overflow_x_scroll()
            .overflow_y_scroll()
            .track_scroll(&self.board_scroll)
            // A wheel or trackpad scroll does not repaint by itself, and the
            // sticky column is drawn at the scroll offset; notify so it stays
            // pinned on the frame the offset moved.
            .on_scroll(cx.listener(|_, _, _, cx| cx.notify()))
            .child(content);
        root = root.child(scroller);
        root = root.child(self.render_lane_index(&lane_counts, cx));
        // The filter menu is painted over the whole board as a deferred
        // popover anchored under its trigger; inside the header the scroller
        // would paint and hit-test over it.
        if self.filter_open
            && let Some(anchor) = *self.filter_anchor.borrow()
        {
            root = root.child(
                deferred(
                    anchored()
                        .anchor(Anchor::TopRight)
                        .position(point(anchor.right(), anchor.bottom()))
                        .child(self.render_filter_menu(cx)),
                )
                .with_priority(1),
            );
        }
        root.into_any_element()
    }

    /// The board header: scope title, visible summary and count, and the filter
    /// menu.
    fn render_board_header(
        &self,
        scope_title: &str,
        model: &Board<'_>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let summary = model
            .summary
            .iter()
            .map(|(column, count)| format!("{count} {}", column.state_word()))
            .collect::<Vec<_>>()
            .join(" · ");
        let count = plural(model.visible, "run");
        let count_label = format!("{count} visible");
        let mut head = div()
            .debug_selector(|| "flow-board-head".into())
            .flex_shrink_0()
            .flex()
            .flex_col()
            .gap(px(4.))
            .px(px(theme::scaled(24.)))
            .pt(px(theme::scaled(18.)))
            .pb(px(theme::scaled(12.)))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(10.))
                    .child(
                        div()
                            .id("flow-board-title")
                            .debug_selector(|| "flow-board-title".into())
                            .role(gpui::Role::Heading)
                            .aria_label(scope_title.to_owned())
                            .test_support()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_size(px(theme::font_list_title()))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(theme::text())
                            .child(scope_title.to_owned()),
                    )
                    .child(
                        div()
                            .id("flow-board-count")
                            .debug_selector(|| "flow-board-count".into())
                            .role(gpui::Role::Status)
                            .aria_label(count_label)
                            .test_support()
                            .flex_shrink_0()
                            .text_size(px(theme::font_sub()))
                            .text_color(theme::text_muted())
                            .child(count),
                    )
                    .child(self.filter_button(cx)),
            );
        if !summary.is_empty() {
            head = head.child(
                div()
                    .id("flow-board-summary")
                    .debug_selector(|| "flow-board-summary".into())
                    .role(gpui::Role::Status)
                    .aria_label(summary.clone())
                    .test_support()
                    .text_size(px(theme::font_sub()))
                    .text_color(theme::text_muted())
                    .child(summary),
            );
        }
        if self.scanning {
            head = head.child(
                div()
                    .id("flow-board-reading")
                    .debug_selector(|| "flow-board-reading".into())
                    .role(gpui::Role::Status)
                    .aria_label("Reading repositories…")
                    .test_support()
                    .text_size(px(theme::font_sub()))
                    .text_color(theme::text_muted())
                    .child("Reading repositories…"),
            );
        }
        head.into_any_element()
    }

    /// The filter menu: All runs, Needs you, Running, Landed and Archived
    /// runs, with Attention First as the default lens and Clear filters while
    /// an ordinary filter is active.
    fn filter_button(&self, cx: &mut Context<Self>) -> AnyElement {
        // The popover's mouse-down-out closes the menu before the trigger's
        // click lands, so the click uses the state the trigger was drawn with.
        let was_open = self.filter_open;
        let recorded = Rc::clone(&self.filter_anchor);
        // The trigger says it filters runs (`Show: All runs`) and keeps the
        // outlined menu shape, so it cannot be mistaken for the Runs list's
        // quiet repository scope chips a pane to its left.
        let shown = if self.attention_first {
            "Show: Attention First".to_owned()
        } else {
            self.filter.trigger_label()
        };
        let glyph = if self.attention_first {
            "icons/icon-shield.svg"
        } else {
            self.filter.icon()
        };
        let trigger = menu_trigger(
            "flow-runs-filter",
            format!("Filter the runs: {}", shown),
            shown,
            glyph,
        );
        // One handle, one tracked element: while the menu is open `filter_focus`
        // belongs to the menu card; once closed it returns to this trigger.
        let trigger = if self.filter_open {
            trigger
        } else {
            trigger.track_focus(&self.filter_focus).tab_index(0)
        };
        let trigger = trigger
            .focus_visible(|style| style.bg(theme::raised()))
            .on_click(cx.listener(move |this, _, window, cx| {
                this.filter_open = !was_open;
                window.focus(&this.filter_focus, cx);
                cx.notify();
            }))
            .on_key_down(cx.listener(move |this, event: &KeyDownEvent, window, cx| {
                if matches!(event.keystroke.key.as_str(), "enter" | "space" | " ") {
                    this.filter_open = !this.filter_open;
                    if this.filter_open {
                        window.focus(&this.filter_focus, cx);
                    }
                    cx.notify();
                    cx.stop_propagation();
                }
            }))
            .test_support();
        div()
            .relative()
            .flex()
            .items_center()
            .child(trigger)
            .on_children_prepainted(move |bounds, _, _| {
                let mut recorded = recorded.borrow_mut();
                *recorded = bounds.first().copied();
            })
            .into_any_element()
    }

    /// The filter menu's card: All runs, Needs you, Running, Landed and
    /// Archived runs, plus Clear filters while a filter is active.
    fn render_filter_menu(&self, cx: &mut Context<Self>) -> AnyElement {
        let attention = self.attention_first;
        let mut menu = controls::popover_card()
            .id("flow-filter-menu")
            .debug_selector(|| "flow-filter-menu".into())
            .role(gpui::Role::Menu)
            .aria_label("Filter the runs")
            .min_w(px(theme::scaled(FILTER_MENU_WIDTH)))
            .occlude()
            .track_focus(&self.filter_focus)
            .focus_visible(|style| style.border_color(theme::accent()))
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                let options = filter_options();
                let current = filter_choice_index(this.attention_first, this.filter);
                match event.keystroke.key.as_str() {
                    "down" => {
                        let next = (current + 1) % options.len();
                        this.apply_filter_choice(options[next], cx);
                    }
                    "up" => {
                        let next = (current + options.len() - 1) % options.len();
                        this.apply_filter_choice(options[next], cx);
                    }
                    "home" => this.apply_filter_choice(options[0], cx),
                    "end" => this.apply_filter_choice(options[options.len() - 1], cx),
                    "enter" | "space" | " " | "escape" => {
                        this.filter_open = false;
                        window.focus(&this.filter_focus, cx);
                        cx.notify();
                    }
                    _ => return,
                }
                cx.stop_propagation();
            }))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_mouse_down_out(cx.listener(|this, _, _, cx| {
                this.filter_open = false;
                cx.notify();
            }));
        for choice in filter_options() {
            let selector = choice.selector();
            let label = choice.label();
            let glyph = choice.icon();
            let selected = choice.is_selected(attention, self.filter);
            let focus = if choice == FilterChoice::Filter(RunFilter::All) {
                Some(&self.filter_all_focus)
            } else {
                None
            };
            menu = menu.child(menu_option(
                &selector,
                &label,
                glyph,
                selected,
                cx.listener(move |this, _, window, cx| {
                    this.filter_open = false;
                    this.apply_filter_choice(choice, cx);
                    window.focus(&this.filter_focus, cx);
                }),
                cx.listener(move |this, event: &KeyDownEvent, window, cx| {
                    if matches!(event.keystroke.key.as_str(), "enter" | "space" | " ") {
                        this.filter_open = false;
                        this.apply_filter_choice(choice, cx);
                        window.focus(&this.filter_focus, cx);
                        cx.stop_propagation();
                    }
                }),
                focus,
            ));
        }
        if self.filter != RunFilter::All {
            menu = menu.child(menu_option(
                "flow-filter-clear",
                "Clear filters",
                "icons/icon-close.svg",
                false,
                cx.listener(|this, _, window, cx| {
                    this.filter_open = false;
                    this.set_filter(RunFilter::All, cx);
                    window.focus(&this.filter_focus, cx);
                }),
                cx.listener(|this, event: &KeyDownEvent, window, cx| {
                    if matches!(event.keystroke.key.as_str(), "enter" | "space" | " ") {
                        this.filter_open = false;
                        this.set_filter(RunFilter::All, cx);
                        window.focus(&this.filter_focus, cx);
                        cx.stop_propagation();
                    }
                }),
                None,
            ));
        }
        menu.into_any_element()
    }

    /// Apply one selectable filter menu entry without closing the menu: the
    /// open menu's arrows preview filters live and `Enter` / `Esc` close.
    fn apply_filter_choice(&mut self, choice: FilterChoice, cx: &mut Context<Self>) {
        match choice {
            FilterChoice::AttentionFirst => self.set_attention_first(true, cx),
            FilterChoice::Filter(filter) => self.set_filter(filter, cx),
        }
    }

    /// One repository row: a 160 px sticky repository cell and seven lane
    /// cells; the row hugs its tallest cell.
    fn render_board_row(
        &self,
        row: &BoardRow<'_>,
        lanes: &[Column],
        cursor: &Option<RunKey>,
        focused: bool,
        sticky_left: Pixels,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let row_selector = format!("flow-board-row-{}", row.repo.name);
        let mut element = div()
            .debug_selector(move || row_selector.clone())
            .relative()
            .flex()
            .w_full()
            .border_b_1()
            .border_color(theme::hairline())
            // The layout spacer the sticky repository cell paints over.
            .child(div().w(px(REPO_COLUMN_WIDTH)).flex_shrink_0());
        for column in lanes.iter().copied() {
            let cards = row.cell(column);
            let cell_selector = format!("flow-board-cell-{}-{}", row.repo.name, column.key());
            let keys: Vec<RunKey> = cards.iter().map(|card| card.run.key.clone()).collect();
            let recorded = Rc::clone(&self.card_bounds);
            let mut cell =
                lane_cell(div().debug_selector(move || cell_selector.clone())).py(px(8.));
            for card in cards {
                cell = cell.child(self.render_board_card(row, column, card, cursor, focused, cx));
            }
            // The one place that knows where a card landed: the scroller sees
            // only its direct children, and cards sit inside their cells.
            cell = cell.on_children_prepainted(move |bounds, _, _| {
                let mut recorded = recorded.borrow_mut();
                for (key, bounds) in keys.iter().cloned().zip(bounds) {
                    recorded.push((key, bounds));
                }
            });
            element = element.child(cell);
        }
        element = element.child(self.render_repo_cell(row, sticky_left, cx));
        element.into_any_element()
    }

    /// The sticky repository cell of one row: star, repository-name button
    /// (opens Repos), matching run count with the total when narrowed, and the
    /// repository's latest age.
    fn render_repo_cell(
        &self,
        row: &BoardRow<'_>,
        sticky_left: Pixels,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let repo = row.repo;
        let selector = format!("flow-board-repo-cell-{}", repo.name);
        let star_selector = format!("flow-board-star-{}", repo.name);
        let name_selector = format!("flow-board-repo-{}", repo.name);
        let count_selector = format!("flow-board-repo-count-{}", repo.name);
        let age_selector = format!("flow-board-repo-age-{}", repo.name);
        let starred = self.settings.is_favorite(&repo.path);
        let star_label = if starred {
            format!("Remove {} from favorites", repo.name)
        } else {
            format!("Add {} to favorites", repo.name)
        };
        let star_path = repo.path.clone();
        let name_path = repo.path.clone();
        let count = match row.total {
            Some(total) => format!("{} of {} runs", row.matching, total),
            None => plural(row.matching, "run"),
        };
        // The count is also the cell's status word for assistive tech and for
        // the probes: the narrowed form names the denominator, so a filter or
        // query that hides runs in this repository is visible on the row.
        let count_label = count.clone();

        let mut cell = div()
            .id(SharedString::from(selector.clone()))
            .debug_selector(move || selector.clone())
            .absolute()
            .top_0()
            .bottom(px(1.))
            .left(sticky_left)
            .w(px(REPO_COLUMN_WIDTH))
            .bg(theme::panel())
            .px(px(12.))
            .py(px(8.))
            .flex()
            .flex_col()
            .gap(px(4.))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(4.))
                    .min_w_0()
                    .child(
                        div()
                            .id(SharedString::from(star_selector.clone()))
                            .debug_selector(move || star_selector.clone())
                            .a11y_button(star_label.clone())
                            .test_support()
                            .flex_shrink_0()
                            .flex()
                            .items_center()
                            .justify_center()
                            .w(px(22.))
                            .h(px(22.))
                            .rounded(px(6.))
                            .cursor_pointer()
                            .hover(|style| style.bg(theme::raised()))
                            .tooltip(tooltip_text(star_label))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.toggle_favorite(star_path.clone(), cx);
                            }))
                            .child(icon(
                                if starred {
                                    "icons/icon-star-filled.svg"
                                } else {
                                    "icons/icon-star.svg"
                                },
                                px(theme::icon_small()),
                                if starred {
                                    theme::accent_ink()
                                } else {
                                    theme::text_muted()
                                },
                            )),
                    )
                    .child(
                        div()
                            .id(SharedString::from(name_selector.clone()))
                            .debug_selector(move || name_selector.clone())
                            .a11y_button(format!("Open {} in Repos", repo.name))
                            .test_support()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_size(px(theme::font_name()))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(theme::text())
                            .cursor_pointer()
                            .hover(|style| style.text_color(theme::accent_ink()))
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.open_repo_from_board(name_path.clone(), window, cx);
                            }))
                            .child(repo.name.clone()),
                    ),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .min_w_0()
                    .text_size(px(theme::font_row_meta()))
                    .text_color(theme::text_muted())
                    .child(
                        div()
                            .id(SharedString::from(count_selector.clone()))
                            .debug_selector(move || count_selector.clone())
                            .role(gpui::Role::Status)
                            .aria_label(count_label)
                            .test_support()
                            .flex_shrink_0()
                            .child(count),
                    )
                    .when_some(row.latest_age.clone(), |line, age| {
                        line.child(
                            div()
                                .debug_selector(move || age_selector.clone())
                                .flex_shrink_0()
                                .child(age),
                        )
                    }),
            );
        if let Some(note) = &repo.note {
            cell = cell.tooltip(tooltip_text(note.clone()));
        }
        cell.into_any_element()
    }

    /// One card: title at 13.5/18 clamped to two lines with the whole title in
    /// the card's tooltip and accessible name, the lane cue and meta line with
    /// the current step and the run's age, the driving status when this
    /// window's engine is driving it, the attention inset edge for
    /// Waiting/Blocked and the running progress line for Running.
    fn render_board_card(
        &self,
        row: &BoardRow<'_>,
        column: Column,
        card: &BoardCard<'_>,
        cursor: &Option<RunKey>,
        focused: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let run = card.run;
        let key = run.key.clone();
        let selector = format!("flow-card-{}-{}", repo_label(&key.repo), key.id);
        let meta_text = match run.age() {
            Some(age) => format!("{}, {age}", card.meta.text),
            None => card.meta.text.clone(),
        };
        let driving = self.driving(&key);
        // Door wait sits in the Running lane but is an amber environment
        // warning (GLOSSARY), matching the Run head's amber Warning pill.
        let door_wait = run.waiting_for_door && !driving && !run.status.is_terminal();
        let state_label = if door_wait {
            "Warning: waiting for Warp Agent"
        } else {
            column.label()
        };
        let label = format!(
            "Open {}, {}, {}, {meta_text}",
            run.title, row.repo.name, state_label,
        );
        let title_selector = format!("flow-card-title-{}-{}", repo_label(&key.repo), key.id);
        let meta_selector = format!("flow-card-meta-{}-{}", repo_label(&key.repo), key.id);
        let is_cursor = focused && cursor.as_ref() == Some(&key);
        let click_key = key.clone();
        let context_key = key.clone();
        let mut element = div()
            .id(SharedString::from(selector.clone()))
            .debug_selector(move || selector.clone())
            .a11y_button(label)
            .test_support()
            .relative()
            .flex()
            .flex_col()
            .gap(px(6.))
            .w_full()
            .min_w(px(CARD_MIN_WIDTH))
            .p(px(10.))
            .rounded(px(8.))
            .overflow_hidden()
            .bg(if is_cursor {
                theme::accent_soft()
            } else {
                theme::surface()
            })
            .cursor_pointer()
            .hover(|style| style.bg(theme::raised()))
            .on_click(cx.listener(move |this, _, window, cx| {
                this.open_run(click_key.clone(), window, cx);
            }))
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |this, event: &gpui::MouseDownEvent, window, cx| {
                    cx.stop_propagation();
                    this.open_board_card_menu(context_key.clone(), event.position, window, cx);
                }),
            )
            .child(
                div()
                    .id(SharedString::from(format!(
                        "flow-card-title-node-{}-{}",
                        repo_label(&key.repo),
                        key.id
                    )))
                    .debug_selector(move || title_selector.clone())
                    .w_full()
                    .text_size(px(theme::font_control()))
                    .line_height(relative(1.3))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(theme::text())
                    .line_clamp(2)
                    // The full title, which the two-line clamp may shorten on
                    // screen. It sits on the title itself so the card can
                    // still carry its run's note tooltip without a second one
                    // on the same element.
                    .tooltip(tooltip_text(run.title.clone()))
                    .child(run.title.clone()),
            );

        let mut meta = div()
            .debug_selector(move || meta_selector.clone())
            .flex()
            .items_center()
            .gap(px(6.))
            .min_w(px(0.))
            .text_size(px(theme::font_row_meta()))
            .text_color(theme::text_muted())
            .child(
                div()
                    .flex_shrink_0()
                    .size(px(6.))
                    .rounded_full()
                    .bg(if door_wait {
                        theme::WARN
                    } else {
                        state_hue(column)
                    }),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .child(card.meta.text.clone()),
            );
        if driving {
            meta = meta.child(
                div()
                    .id(SharedString::from(status_id(&key)))
                    .debug_selector({
                        let selector = format!("flow-driving-{}", run.key.id);
                        move || selector.clone()
                    })
                    .role(gpui::Role::Status)
                    .aria_label("Running")
                    .test_support()
                    .flex_shrink_0()
                    .flex()
                    .items_center()
                    .gap(px(5.))
                    .text_size(px(theme::font_meta()))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(theme::BEHIND)
                    .child(motion::spinner(
                        SharedString::from(spinner_id(&key)),
                        "icons/icon-spinner.svg",
                        px(theme::icon_tiny()),
                        theme::BEHIND,
                    ))
                    .child("Running"),
            );
        }
        element = element.child(meta);

        if matches!(column, Column::Waiting | Column::Blocked) {
            let hue = state_hue(column);
            let edge_selector = format!("flow-card-edge-{}-{}", repo_label(&key.repo), run.key.id);
            element = element.child(
                div()
                    .debug_selector(move || edge_selector.clone())
                    .absolute()
                    .top_0()
                    .bottom_0()
                    .left_0()
                    .w(px(2.))
                    .bg(hue),
            );
        }
        if column == Column::Running && !run.waiting_for_door {
            let line_selector =
                format!("flow-card-running-{}-{}", repo_label(&key.repo), run.key.id);
            element = element.child(
                div()
                    .debug_selector(move || line_selector.clone())
                    .absolute()
                    .left_0()
                    .right_0()
                    .bottom_0()
                    .h(px(2.))
                    .child(motion::progress_line(
                        SharedString::from(running_line_id(&key)),
                        theme::BEHIND,
                    )),
            );
        }
        if let Some(note) = &run.note {
            element = element.tooltip(tooltip_text(note.clone()));
        }
        element.into_any_element()
    }

    // ---- keyboard and navigation ------------------------------------------

    /// The board's keys. Left/Right/Up/Down walk the cards, skipping empty
    /// cells; Home/End go to the ends; Enter opens the cursor's run. Tab and
    /// Shift+Tab hand the focus to the Runs list beside the board.
    fn handle_board_key(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.filter_open {
            // While the Show menu is open its container owns the keyboard;
            // never walk the cursor or open a card behind the menu.
            if event.keystroke.key == "escape" {
                self.filter_open = false;
                window.focus(&self.filter_focus, cx);
                cx.notify();
            }
            cx.stop_propagation();
            return;
        }
        if event.keystroke.key == "tab" {
            if let Some(direction) = pane_nav::direction(event)
                && self
                    .pane_nav
                    .move_from(&self.board_focus, direction, window, cx)
            {
                cx.stop_propagation();
            }
            return;
        }
        if let Some(key) = list_nav::list_key(event)
            && self.move_cursor(key, window, cx)
        {
            cx.stop_propagation();
            return;
        }
        // The board's one unmodified letter: copy the cursor's run id, the
        // keycap the old list's run menu showed on `Copy run id`.
        if event.keystroke.key == "c"
            && !event.keystroke.modifiers.control
            && !event.keystroke.modifiers.alt
            && !event.keystroke.modifiers.platform
            && let Some(key) = self.cursor.clone()
        {
            cx.write_to_clipboard(ClipboardItem::new_string(key.id));
            cx.stop_propagation();
        }
    }

    /// Move the board's cursor over the real visible cards, skipping empty
    /// cells. Enter opens the cursor's run. Returns whether the board answered
    /// the key.
    pub(crate) fn move_cursor(
        &mut self,
        key: ListKey,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let model = board_lens(
            &self.snapshot,
            self.selected_repo.as_deref(),
            self.filter,
            self.attention_first,
            &self.query,
            &self.settings.archived,
        );
        let first = model
            .rows
            .iter()
            .flat_map(|row| row.cells.iter().flatten())
            .map(|card| card.run.key.clone())
            .next();
        let Some(first) = first else {
            return false;
        };
        let current = self
            .cursor
            .clone()
            .filter(|cursor| {
                model
                    .rows
                    .iter()
                    .flat_map(|row| row.cells.iter().flatten())
                    .any(|card| &card.run.key == cursor)
            })
            .unwrap_or(first);
        if key == ListKey::Enter {
            self.open_run(current, window, cx);
            return true;
        }
        if key == ListKey::Menu {
            let at = self
                .card_bounds
                .borrow()
                .iter()
                .find(|(card, _)| card == &current)
                .map(|(_, bounds)| (bounds.origin.x, bounds.origin.y + bounds.size.height));
            if let Some((x, y)) = at {
                self.open_board_card_menu(current, point(x + px(8.), y - px(8.)), window, cx);
            }
            return true;
        }
        let Some(start) = board_position(&model, &current) else {
            return false;
        };
        let position = match key {
            ListKey::Up => step_vertical(&model, start, false),
            ListKey::Down => step_vertical(&model, start, true),
            ListKey::Left => step_horizontal(&model, start, false),
            ListKey::Right => step_horizontal(&model, start, true),
            ListKey::Home => board_first(&model).unwrap_or(start),
            ListKey::End => board_last(&model).unwrap_or(start),
            ListKey::PageUp => {
                let mut position = start;
                for _ in 0..PAGE {
                    position = step_vertical(&model, position, false);
                }
                position
            }
            ListKey::PageDown => {
                let mut position = start;
                for _ in 0..PAGE {
                    position = step_vertical(&model, position, true);
                }
                position
            }
            ListKey::Enter | ListKey::Menu => unreachable!("handled above"),
        };
        let next = model.rows[position.0].cells[position.1][position.2]
            .run
            .key
            .clone();
        if next != current {
            self.cursor = Some(next);
            self.reveal_cursor();
            cx.notify();
        }
        true
    }

    /// Scroll the board so the cursor's card is wholly in view, clear of the
    /// sticky repository column. The bounds come from the last frame's prepaint
    /// and the board's single scroll handle carries both axes.
    pub(crate) fn reveal_cursor(&mut self) {
        let Some(key) = self.cursor.clone() else {
            return;
        };
        let bounds = self
            .card_bounds
            .borrow()
            .iter()
            .find(|(card, _)| card == &key)
            .map(|(_, bounds)| *bounds);
        let Some(bounds) = bounds else {
            return;
        };
        let viewport = self.board_scroll.bounds();
        if viewport.size.width <= px(0.) && viewport.size.height <= px(0.) {
            // the board has not been laid out yet
            return;
        }
        // A gpui scroll offset is never positive: content moves up and left, so
        // an offset lives in `[-max, 0]` and scrolling *down* decreases it.
        let offset = self.board_scroll.offset();
        let max = self.board_scroll.max_offset();
        let mut next = offset;
        let left_edge = viewport.left() + px(REPO_COLUMN_WIDTH);
        if bounds.left() < left_edge {
            next.x += left_edge - bounds.left();
        } else if bounds.right() > viewport.right() {
            next.x -= bounds.right() - viewport.right();
        }
        if bounds.top() < viewport.top() {
            next.y += viewport.top() - bounds.top();
        } else if bounds.bottom() > viewport.bottom() {
            next.y -= bounds.bottom() - viewport.bottom();
        }
        next.x = next.x.clamp(-max.x, px(0.));
        next.y = next.y.clamp(-max.y, px(0.));
        if next != offset {
            self.board_scroll.set_offset(gpui::point(next.x, next.y));
        }
    }

    /// Open one repository from its board row's name in the Repos section,
    /// landing on its repository flow view. The board view is pushed first, so
    /// Back returns to the exact scope.
    pub(crate) fn open_repo_from_board(
        &mut self,
        path: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.section == Section::Repos {
            self.selected_repo = Some(path);
            self.flow_route = None;
            self.open_screen(Some(Screen::RepoFlows), window, cx);
            return;
        }
        self.push_history();
        self.adopt_repo(Some(path), cx);
        self.section = Section::Repos;
        self.flow_route = None;
        self.open_screen(Some(Screen::RepoFlows), window, cx);
    }
}

/// Where one card sits on the visible board: repository row, lane column and
/// card index inside that cell.
type BoardPosition = (usize, usize, usize);

fn board_position(model: &Board<'_>, key: &RunKey) -> Option<BoardPosition> {
    for (row_index, row) in model.rows.iter().enumerate() {
        for (column_index, cell) in row.cells.iter().enumerate() {
            if let Some(card_index) = cell.iter().position(|card| &card.run.key == key) {
                return Some((row_index, column_index, card_index));
            }
        }
    }
    None
}

fn board_first(model: &Board<'_>) -> Option<BoardPosition> {
    for (row_index, row) in model.rows.iter().enumerate() {
        for (column_index, cell) in row.cells.iter().enumerate() {
            if !cell.is_empty() {
                return Some((row_index, column_index, 0));
            }
        }
    }
    None
}

fn board_last(model: &Board<'_>) -> Option<BoardPosition> {
    for (row_index, row) in model.rows.iter().enumerate().rev() {
        for (column_index, cell) in row.cells.iter().enumerate().rev() {
            if !cell.is_empty() {
                return Some((row_index, column_index, cell.len() - 1));
            }
        }
    }
    None
}

/// Move one step up or down: inside the card stack of a cell first, then to
/// the next repository row that has a card in the same lane, skipping empty
/// cells.
fn step_vertical(model: &Board<'_>, position: BoardPosition, down: bool) -> BoardPosition {
    let (row_index, column_index, card_index) = position;
    let cell = &model.rows[row_index].cells[column_index];
    if down {
        if card_index + 1 < cell.len() {
            return (row_index, column_index, card_index + 1);
        }
        for (next_row, row) in model.rows.iter().enumerate().skip(row_index + 1) {
            let next = &row.cells[column_index];
            if !next.is_empty() {
                return (next_row, column_index, 0);
            }
        }
    } else {
        if card_index > 0 {
            return (row_index, column_index, card_index - 1);
        }
        for (next_row, row) in model.rows.iter().enumerate().take(row_index).rev() {
            let next = &row.cells[column_index];
            if !next.is_empty() {
                return (next_row, column_index, next.len() - 1);
            }
        }
    }
    position
}

/// Move one step left or right across the lanes of one repository row,
/// skipping empty cells and landing on the first card of the next cell.
fn step_horizontal(model: &Board<'_>, position: BoardPosition, right: bool) -> BoardPosition {
    let (row_index, column_index, _) = position;
    let row = &model.rows[row_index];
    if right {
        for (next_column, cell) in row.cells.iter().enumerate().skip(column_index + 1) {
            if !cell.is_empty() {
                return (row_index, next_column, 0);
            }
        }
    } else {
        for (next_column, cell) in row.cells.iter().enumerate().take(column_index).rev() {
            if !cell.is_empty() {
                return (row_index, next_column, 0);
            }
        }
    }
    position
}

/// The one column rule every row shares: a lane takes an equal share of the
/// board's width but never less than [`LANE_MIN_WIDTH`]. The lane header row
/// and every repository row lay their seven lanes out through this, so a
/// lane's header and its cells always have the same x and the same width.
fn lane_cell<E>(element: E) -> E
where
    E: Styled + ParentElement,
{
    element
        .flex_1()
        .min_w(px(LANE_MIN_WIDTH))
        .flex()
        .flex_col()
        .gap(px(8.))
        .px(px(CELL_PAD))
}

/// One lane header: a state dot, the lane label and the visible count, laid
/// out by the same column rule as the lane's cells.
fn render_lane_header(column: Column, count: usize) -> AnyElement {
    let selector = format!("flow-column-{}", column.key());
    let count_selector = format!("flow-column-{}-count", column.key());
    let id = format!("flow-lane-{}", column.key());
    let hue = state_hue(column);
    lane_cell(
        div()
            .id(SharedString::from(id))
            .debug_selector(move || selector.clone())
            .role(gpui::Role::ColumnHeader)
            .aria_label(format!("{}: {count} visible", column.label()))
            .test_support(),
    )
    .items_center()
    .flex_row()
    .gap(px(8.))
    .h(px(theme::scaled(theme::LANE_HEIGHT)))
    .child(div().size(px(7.)).rounded_full().bg(hue))
    .child(
        div()
            .text_size(px(theme::font_label()))
            .font_weight(FontWeight::MEDIUM)
            .text_color(if column.is_attention() {
                hue
            } else {
                theme::text_dim()
            })
            .child(column.label()),
    )
    .child(div().flex_1())
    .child(
        div()
            .debug_selector(move || count_selector.clone())
            .font_family(theme::code_font())
            .text_size(px(theme::font_micro()))
            .text_color(theme::text_muted())
            .child(count.to_string()),
    )
    .into_any_element()
}

/// The sticky corner over the repository column in the lane header row.
fn corner_cell(sticky_left: Pixels) -> AnyElement {
    div()
        .debug_selector(|| "flow-board-corner".into())
        .absolute()
        .top_0()
        .bottom(px(1.))
        .left(sticky_left)
        .w(px(REPO_COLUMN_WIDTH))
        .bg(theme::panel())
        .px(px(12.))
        .flex()
        .items_center()
        .child(
            div()
                .text_size(px(theme::font_micro()))
                .text_color(theme::text_muted())
                .child("Repository"),
        )
        .into_any_element()
}

impl FlowApp {
    /// The lane index: one quiet chip per workflow lane under the scroller,
    /// naming the lane and its visible count. A lane whose column sits wholly
    /// or partly outside the board's horizontal viewport takes a dot and the
    /// readable ink, so the lanes an overflow hides are named where the eye
    /// ends rather than only beyond the right edge. Choosing a chip scrolls
    /// that lane's column into the viewport.
    fn render_lane_index(
        &self,
        lane_counts: &[(Column, usize)],
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let viewport = self.board_scroll.bounds();
        let offset = self.board_scroll.offset();
        let laid_out = viewport.size.width > px(0.);
        let cursor = (*self.lane_cursor.borrow()).min(lane_counts.len().saturating_sub(1));
        // The board's lane columns in viewport coordinates: the sticky
        // repository column covers the first `REPO_COLUMN_WIDTH` of the
        // viewport, because it paints over whatever scrolls beneath it.
        let lane_left = |index: usize| {
            viewport.left() + px(REPO_COLUMN_WIDTH) + offset.x + px(LANE_MIN_WIDTH) * index as f32
        };
        let mut row = div()
            .id("flow-board-lane-index")
            .debug_selector(|| "flow-board-lane-index".into())
            .role(gpui::Role::Group)
            .aria_label("Lanes")
            .test_support()
            .track_focus(&self.lane_index_focus)
            .tab_index(0)
            .focus_visible(|style| style.bg(theme::raised()))
            .flex_shrink_0()
            .flex()
            .items_center()
            .gap(px(4.))
            .px(px(theme::scaled(12.)))
            .py(px(6.))
            .border_t_1()
            .border_color(theme::hairline())
            .text_size(px(theme::font_meta()))
            .text_color(theme::text_muted())
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, _, cx| {
                let lanes = board_lanes(this.attention_first);
                if lanes.is_empty() {
                    return;
                }
                let mut cursor = (*this.lane_cursor.borrow()).min(lanes.len() - 1);
                let key = event.keystroke.key.as_str();
                let next = match key {
                    "right" | "down" => Some((cursor + 1).min(lanes.len() - 1)),
                    "left" | "up" => Some(cursor.saturating_sub(1)),
                    "home" => Some(0),
                    "end" => Some(lanes.len() - 1),
                    _ => None,
                };
                if let Some(next) = next {
                    if next != cursor {
                        cursor = next;
                        *this.lane_cursor.borrow_mut() = cursor;
                        cx.notify();
                    }
                    cx.stop_propagation();
                    return;
                }
                if matches!(key, "enter" | "space" | " ") {
                    this.reveal_lane(lanes[cursor]);
                    cx.notify();
                    cx.stop_propagation();
                }
            }));
        for (index, (column, count)) in lane_counts.iter().enumerate() {
            let column = *column;
            let count = *count;
            let left = lane_left(index);
            let clipped = laid_out
                && (left < viewport.left() + px(REPO_COLUMN_WIDTH) - px(1.)
                    || left + px(LANE_MIN_WIDTH) > viewport.right() + px(1.));
            row = row.child(self.render_lane_chip(column, count, clipped, index == cursor, cx));
        }
        row.into_any_element()
    }

    /// One lane-index chip: the lane's hue dot, its label and count. A lane
    /// outside the viewport takes a second, filled dot — a shape, not only a
    /// colour — and the board's text ink.
    fn render_lane_chip(
        &self,
        column: Column,
        count: usize,
        clipped: bool,
        cursor: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let selector = format!("flow-board-lane-index-{}", column.key());
        let label_selector = format!("flow-board-lane-index-label-{}", column.key());
        let id = format!("flow-lane-index-{}", column.key());
        let hue = state_hue(column);
        let count = plural(count, "run");
        let name = if clipped {
            format!("{}, {count}, off screen", column.label())
        } else {
            format!("{}, {count}", column.label())
        };
        div()
            .id(SharedString::from(id))
            .debug_selector(move || selector.clone())
            .a11y_button(name)
            .test_support()
            .flex_shrink_0()
            .flex()
            .items_center()
            .gap(px(5.))
            .h(px(theme::scaled(theme::CHIP_HEIGHT)))
            .px(px(8.))
            .rounded(px(6.))
            .cursor_pointer()
            .when(cursor, |chip| chip.bg(theme::accent_soft()))
            .hover(|style| style.bg(theme::raised()))
            .tooltip(tooltip_text(format!("Show the {} lane", column.label())))
            .on_click(cx.listener(move |this, _, _, cx| {
                this.reveal_lane(column);
                cx.notify();
            }))
            .child(div().flex_shrink_0().size(px(6.)).rounded_full().bg(hue))
            .child(
                div()
                    .debug_selector(move || label_selector.clone())
                    .flex_shrink_0()
                    .text_color(if clipped {
                        theme::text()
                    } else {
                        theme::text_muted()
                    })
                    .child(column.label()),
            )
            .child(
                div()
                    .flex_shrink_0()
                    .flex()
                    .items_center()
                    .gap(px(4.))
                    .font_family(theme::code_font())
                    .child(count)
                    .when(clipped, |count| count.child(off_screen_dot())),
            )
            .into_any_element()
    }

    /// Scroll the board horizontally so `column`'s lane is wholly inside the
    /// viewport's lane area: the viewport left of the sticky repository
    /// column through its right edge. Workflow order is the lane order, so
    /// the lane's left edge is one [`LANE_MIN_WIDTH`] per lane past the
    /// repository column of the board's content.
    pub(crate) fn reveal_lane(&mut self, column: Column) {
        let lanes = board_lanes(self.attention_first);
        let Some(index) = lanes.iter().position(|lane| *lane == column) else {
            return;
        };
        let viewport = self.board_scroll.bounds();
        if viewport.size.width <= px(0.) {
            // the board has not been laid out yet
            return;
        }
        let offset = self.board_scroll.offset();
        let max = self.board_scroll.max_offset();
        // The content's own left edge in viewport coordinates, before any
        // scroll: the viewport's left plus the repository column the lane
        // must clear.
        let content_left = viewport.left() + px(REPO_COLUMN_WIDTH);
        let lane_left = content_left + offset.x + px(LANE_MIN_WIDTH) * index as f32;
        let lane_width = px(LANE_MIN_WIDTH).min(viewport.size.width - px(REPO_COLUMN_WIDTH));
        let mut next = offset;
        if lane_left < content_left {
            next.x = -px(LANE_MIN_WIDTH) * index as f32;
        } else if lane_left + lane_width > viewport.right() {
            next.x = -(px(LANE_MIN_WIDTH) * index as f32 + lane_width
                - (viewport.size.width - px(REPO_COLUMN_WIDTH)));
        }
        next.x = next.x.clamp(-max.x, px(0.));
        if next.x != offset.x {
            self.board_scroll.set_offset(point(next.x, offset.y));
        }
    }
}

/// The dot a lane-index chip carries when its lane sits outside the board's
/// horizontal viewport: a filled mark in the board's text ink, so the cue is a
/// shape and not only a colour.
fn off_screen_dot() -> gpui::Div {
    div()
        .debug_selector(|| "flow-board-lane-index-offscreen".into())
        .flex_shrink_0()
        .size(px(5.))
        .rounded_full()
        .bg(theme::text())
}

/// The verbs one board card's right-click (or Menu key) context menu offers.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum BoardCardAction {
    Open,
    Abandon,
    Archive,
    Delete,
}

struct BoardCardMenuRow {
    action: BoardCardAction,
    selector: &'static str,
    label: String,
    glyph: &'static str,
    destructive: bool,
    enabled: bool,
    reason: Option<String>,
    separator_before: bool,
}

/// Pure composition of the card context menu from the run's current plan,
/// so every row shares `actions::Plan` and `actions::delete_flag` with the
/// run head and palette.
fn board_card_menu_rows(
    run: &Run,
    plan: &actions::Plan,
    delete: Option<actions::Flag>,
    phase: Option<Phase>,
) -> Vec<BoardCardMenuRow> {
    let moving = run.status == RunState::Running
        || phase.is_some_and(|phase| {
            matches!(
                phase,
                Phase::Starting | Phase::Running | Phase::Pausing | Phase::Finishing
            )
        });
    let can_archive = run.archived || !moving;
    let mut rows = vec![BoardCardMenuRow {
        action: BoardCardAction::Open,
        selector: "flow-card-menu-open",
        label: "Open run".to_owned(),
        glyph: "icons/icon-arrow-right.svg",
        destructive: false,
        enabled: true,
        reason: None,
        separator_before: false,
    }];
    if let Some(abandon) = plan.abandon {
        rows.push(BoardCardMenuRow {
            action: BoardCardAction::Abandon,
            selector: "flow-card-menu-abandon",
            label: "Abandon run".to_owned(),
            glyph: "icons/icon-close.svg",
            destructive: true,
            enabled: abandon.enabled,
            reason: abandon.reason.map(str::to_owned),
            separator_before: true,
        });
    }
    rows.push(BoardCardMenuRow {
        action: BoardCardAction::Archive,
        selector: "flow-card-menu-archive",
        label: if run.archived {
            "Restore run".to_owned()
        } else {
            "Archive run".to_owned()
        },
        glyph: "icons/icon-box.svg",
        destructive: false,
        enabled: can_archive,
        reason: (!can_archive).then(|| "Pause the run before archiving.".to_owned()),
        separator_before: false,
    });
    if let Some(delete) = delete {
        rows.push(BoardCardMenuRow {
            action: BoardCardAction::Delete,
            selector: "flow-card-menu-delete",
            label: "Delete run".to_owned(),
            glyph: "icons/icon-trash.svg",
            destructive: true,
            enabled: delete.enabled,
            reason: delete.reason.map(str::to_owned),
            separator_before: true,
        });
    }
    rows
}

fn normalized_card_menu_cursor(rows: &[BoardCardMenuRow], cursor: usize) -> usize {
    if rows.get(cursor).is_some_and(|row| row.enabled) {
        return cursor;
    }
    rows.iter().position(|row| row.enabled).unwrap_or(0)
}

fn step_card_menu_cursor(rows: &[BoardCardMenuRow], cursor: usize, forward: bool) -> usize {
    if rows.is_empty() || !rows.iter().any(|row| row.enabled) {
        return 0;
    }
    let mut index = normalized_card_menu_cursor(rows, cursor);
    for _ in 0..rows.len() {
        index = if forward {
            (index + 1) % rows.len()
        } else {
            (index + rows.len() - 1) % rows.len()
        };
        if rows[index].enabled {
            return index;
        }
    }
    index
}

impl FlowApp {
    pub(crate) fn open_board_card_menu(
        &mut self,
        key: RunKey,
        at: gpui::Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.snapshot.find(&key).is_none() {
            return;
        }
        self.filter_open = false;
        self.board_card_menu = Some(BoardCardMenuState { key, at, cursor: 0 });
        window.focus(&self.board_card_menu_focus, cx);
        cx.notify();
    }

    pub(crate) fn close_board_card_menu(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.board_card_menu.take().is_some() {
            window.focus(&self.board_focus, cx);
            cx.notify();
        }
    }

    fn board_card_rows_for(&self, key: &RunKey) -> Vec<BoardCardMenuRow> {
        let Some(run) = self.snapshot.find(key) else {
            return Vec::new();
        };
        let phase = self.host_snapshot.run(&run.dir).map(|host| host.phase);
        let busy = self.repo_busy_for(run);
        let plan = actions::plan_with_busy(run, phase, self.run_elsewhere(run), busy.as_ref());
        let delete = actions::delete_flag(run, phase);
        board_card_menu_rows(run, &plan, delete, phase)
    }

    /// The card context menu's overlay: anchored at the pointer (or the
    /// card's bottom edge for the Menu key), closed by an outside click or
    /// Escape, with arrow + Enter keyboard operation.
    pub(crate) fn render_board_card_menu(&mut self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let menu = self.board_card_menu.clone()?;
        let rows = self.board_card_rows_for(&menu.key);
        if rows.is_empty() {
            self.board_card_menu = None;
            return None;
        }
        let active_cursor = normalized_card_menu_cursor(&rows, menu.cursor);
        let key = menu.key.clone();

        let mut card = controls::popover_card()
            .id("flow-board-card-menu")
            .debug_selector(|| "flow-board-card-menu".into())
            .role(gpui::Role::Menu)
            .aria_label("Run actions")
            .min_w(px(theme::scaled(210.)))
            .occlude()
            .track_focus(&self.board_card_menu_focus)
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                this.handle_board_card_menu_key(event, window, cx);
            }))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_mouse_down(MouseButton::Right, |_, _, cx| cx.stop_propagation());

        for (index, row) in rows.iter().enumerate() {
            if row.separator_before {
                card = card.child(div().my(px(4.)).h(px(1.)).w_full().bg(theme::hairline()));
            }
            let selector = row.selector;
            let row_key = key.clone();
            let label = row.label.clone();
            let enabled = row.enabled;
            let action = row.action;
            let ink = if row.destructive && enabled {
                theme::DANGER
            } else {
                theme::text_dim()
            };
            let mut item = div()
                .id(SharedString::from(format!("{selector}-slot")))
                .rounded(px(6.))
                .when(index == active_cursor, |el| el.bg(theme::HOVER))
                .when(!enabled, |el| el.opacity(0.55))
                .child(controls::menu_row_with_icon(
                    selector,
                    label,
                    row.glyph,
                    ink,
                    None,
                    row.destructive,
                    theme::font_control(),
                    cx.listener(move |this, _, window, cx| {
                        if enabled {
                            this.activate_board_card_action(row_key.clone(), action, window, cx);
                        }
                    }),
                ));
            if let Some(reason) = &row.reason {
                item = item.tooltip(tooltip_text(reason.clone()));
            }
            card = card.child(item);
        }

        let close_click = |this: &mut FlowApp,
                           _: &gpui::MouseDownEvent,
                           window: &mut Window,
                           cx: &mut Context<FlowApp>| {
            this.close_board_card_menu(window, cx);
        };
        let catcher = div()
            .id("flow-board-card-menu-catcher")
            .debug_selector(|| "flow-board-card-menu-catcher".into())
            .absolute()
            .inset_0()
            .occlude()
            .on_mouse_down(MouseButton::Left, cx.listener(close_click))
            .on_mouse_down(MouseButton::Right, cx.listener(close_click))
            .child(
                anchored()
                    .anchor(Anchor::TopLeft)
                    .position(menu.at)
                    .offset(point(px(4.), px(4.)))
                    .snap_to_window_with_margin(px(8.))
                    .child(card),
            );
        Some(deferred(catcher).with_priority(1).into_any_element())
    }

    fn handle_board_card_menu_key(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(menu) = self.board_card_menu.clone() else {
            return;
        };
        let rows = self.board_card_rows_for(&menu.key);
        match event.keystroke.key.as_str() {
            "escape" => {
                self.close_board_card_menu(window, cx);
                cx.stop_propagation();
            }
            "down" | "up" if !rows.is_empty() => {
                let cursor =
                    step_card_menu_cursor(&rows, menu.cursor, event.keystroke.key == "down");
                if let Some(state) = self.board_card_menu.as_mut() {
                    state.cursor = cursor;
                }
                cx.notify();
                cx.stop_propagation();
            }
            "enter" | "space" | " " if !rows.is_empty() => {
                let action = rows[normalized_card_menu_cursor(&rows, menu.cursor)].action;
                self.activate_board_card_action(menu.key, action, window, cx);
                cx.stop_propagation();
            }
            _ => {}
        }
    }

    /// Run one card menu verb against a fresh read of the snapshot and host
    /// phase, so a stale open menu can never act on a state that moved on.
    fn activate_board_card_action(
        &mut self,
        key: RunKey,
        action: BoardCardAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match action {
            BoardCardAction::Open => {
                self.close_board_card_menu(window, cx);
                self.open_run(key, window, cx);
                return;
            }
            BoardCardAction::Abandon | BoardCardAction::Archive | BoardCardAction::Delete => {}
        }
        let Some(run) = self.snapshot.find(&key).cloned() else {
            self.close_board_card_menu(window, cx);
            return;
        };
        let phase = self.host_snapshot.run(&run.dir).map(|host| host.phase);
        match action {
            BoardCardAction::Abandon => {
                let busy = self.repo_busy_for(&run);
                let plan =
                    actions::plan_with_busy(&run, phase, self.run_elsewhere(&run), busy.as_ref());
                if !plan.abandon.is_some_and(|flag| flag.enabled) {
                    cx.notify();
                    return;
                }
                self.close_board_card_menu(window, cx);
                self.request_abandon_confirmation(key, run.dir.clone(), window, cx);
            }
            BoardCardAction::Archive => {
                let moving = run.status == RunState::Running
                    || phase.is_some_and(|phase| {
                        matches!(
                            phase,
                            Phase::Starting | Phase::Running | Phase::Pausing | Phase::Finishing
                        )
                    });
                if !(run.archived || !moving) {
                    cx.notify();
                    return;
                }
                self.close_board_card_menu(window, cx);
                self.archive_run(run.dir.clone(), !run.archived, cx);
            }
            BoardCardAction::Delete => {
                if !actions::delete_flag(&run, phase).is_some_and(|flag| flag.enabled) {
                    cx.notify();
                    return;
                }
                self.close_board_card_menu(window, cx);
                self.request_delete_confirmation(key, window, cx);
            }
            BoardCardAction::Open => unreachable!("handled above"),
        }
    }
}

// ---- the filter menu --------------------------------------------------------

/// One selectable row of the filter menu, in menu order.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum FilterChoice {
    AttentionFirst,
    Filter(RunFilter),
}

impl FilterChoice {
    fn selector(self) -> String {
        match self {
            Self::AttentionFirst => "flow-filter-attention-first".to_owned(),
            Self::Filter(filter) => format!("flow-filter-{}", filter.key()),
        }
    }

    fn label(self) -> String {
        match self {
            Self::AttentionFirst => "Attention First".to_owned(),
            Self::Filter(filter) => filter.label().to_owned(),
        }
    }

    fn icon(self) -> &'static str {
        match self {
            Self::AttentionFirst => "icons/icon-shield.svg",
            Self::Filter(filter) => filter.icon(),
        }
    }

    fn is_selected(self, attention: bool, filter: RunFilter) -> bool {
        match self {
            Self::AttentionFirst => attention,
            Self::Filter(value) => !attention && filter == value,
        }
    }
}

/// The selectable filter rows in render order. Both the renderer and the
/// menu's keyboard handler read this one list so their order cannot drift.
fn filter_options() -> Vec<FilterChoice> {
    std::iter::once(FilterChoice::AttentionFirst)
        .chain(RunFilter::ALL.map(FilterChoice::Filter))
        .collect()
}

/// The menu row index matching the window's current lens/filter.
fn filter_choice_index(attention: bool, filter: RunFilter) -> usize {
    filter_options()
        .iter()
        .position(|choice| choice.is_selected(attention, filter))
        .unwrap_or(1)
}

/// A menu trigger over the board header: an outlined control at the shell's
/// control height, with its glyph, word and chevron. A press stops at the
/// trigger instead of reaching the board.
fn menu_trigger(
    id: &'static str,
    name: String,
    label: String,
    glyph: &'static str,
) -> gpui::Stateful<gpui::Div> {
    div()
        .id(id)
        .debug_selector(move || id.into())
        .role(gpui::Role::Button)
        .aria_label(name)
        .cursor_pointer()
        .flex()
        .items_center()
        .min_w_0()
        .max_w(px(theme::scaled(220.)))
        .h(px(theme::scaled(warpui_kit_core::shell::CONTROL_HEIGHT)))
        .pl(px(10.))
        .pr(px(8.))
        .rounded(px(6.))
        .border_1()
        .border_color(theme::line_strong())
        .bg(theme::panel())
        .text_size(px(theme::font_control()))
        .font_weight(FontWeight::MEDIUM)
        .text_color(theme::text())
        .hover(|style| style.bg(theme::raised()))
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .child(icon(glyph, px(theme::icon_small()), theme::text_muted()))
        .child(label)
        .child(icon(
            "icons/icon-chevron-down.svg",
            px(theme::icon_small()),
            theme::text_muted(),
        ))
}

/// One selectable row of a header menu: the label, its icon and a check at the
/// right edge while it is the one picked.
pub(crate) fn menu_option(
    selector: &str,
    label: &str,
    glyph: &'static str,
    selected: bool,
    on_click: impl Fn(&gpui::ClickEvent, &mut Window, &mut gpui::App) + 'static,
    on_key: impl Fn(&KeyDownEvent, &mut Window, &mut gpui::App) + 'static,
    focus: Option<&gpui::FocusHandle>,
) -> AnyElement {
    let selector = selector.to_owned();
    let debug = selector.clone();
    let label = label.to_owned();
    let row = div()
        .id(SharedString::from(selector))
        .debug_selector(move || debug.clone())
        .role(gpui::Role::MenuItem)
        .aria_label(label.clone())
        .cursor_pointer()
        .flex()
        .items_center()
        .gap(px(10.))
        .h(px(theme::scaled(MENU_ROW_HEIGHT)))
        .px_3()
        .rounded(px(6.))
        .text_size(px(theme::font_control()))
        .font_weight(FontWeight::MEDIUM)
        .text_color(theme::text())
        .when(selected, |row| row.bg(theme::accent_soft()))
        .hover(|style| style.bg(theme::HOVER))
        .focus_visible(|style| style.bg(theme::raised()))
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .on_click(on_click)
        .on_key_down(on_key)
        .child(
            div()
                .flex_shrink_0()
                .flex()
                .items_center()
                .justify_center()
                .w(px(16.))
                .child(icon(glyph, px(theme::icon_small()), theme::text_muted())),
        )
        .child(div().flex_1().min_w_0().truncate().child(label))
        .child(
            div()
                .flex_shrink_0()
                .flex()
                .items_center()
                .justify_center()
                .w(px(theme::icon_small()))
                .when(selected, |slot| {
                    slot.child(icon(
                        "icons/icon-check.svg",
                        px(theme::icon_small()),
                        theme::accent_ink(),
                    ))
                }),
        );
    match focus {
        Some(focus) => row.track_focus(focus).test_support().into_any_element(),
        None => row.test_support().into_any_element(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn card_menu_offers_abandon_for_live_runs_and_delete_only_where_deletable() {
        let make = |status: RunState, has_run: bool| Run {
            key: RunKey {
                repo: PathBuf::from("/tmp/repo"),
                id: "demo".to_owned(),
            },
            dir: PathBuf::from("/tmp/repo/.scratch/demo"),
            has_run,
            title: "Demo".into(),
            status,
            column: status.column(false),
            held_result: false,
            waiting_for_door: false,
            step: String::new(),
            workflow: String::new(),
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
        };

        let live = make(RunState::Running, true);
        let live_plan = actions::plan(&live, Some(Phase::Running));
        let rows = board_card_menu_rows(&live, &live_plan, None, Some(Phase::Running));
        assert!(
            rows.iter()
                .any(|row| row.action == BoardCardAction::Abandon && row.enabled)
        );
        assert!(rows.iter().all(|row| row.action != BoardCardAction::Delete));

        let unstarted = make(RunState::ReadyForAgent, false);
        let unstarted_plan = actions::plan(&unstarted, None);
        let rows = board_card_menu_rows(
            &unstarted,
            &unstarted_plan,
            actions::delete_flag(&unstarted, None),
            None,
        );
        assert!(
            rows.iter()
                .all(|row| row.action != BoardCardAction::Abandon)
        );
        assert!(
            rows.iter()
                .any(|row| row.action == BoardCardAction::Delete && row.enabled)
        );

        let abandoned = make(RunState::Abandoned, true);
        let abandoned_plan = actions::plan(&abandoned, None);
        let rows = board_card_menu_rows(
            &abandoned,
            &abandoned_plan,
            actions::delete_flag(&abandoned, None),
            None,
        );
        assert!(
            rows.iter()
                .all(|row| row.action != BoardCardAction::Abandon)
        );
        assert!(
            rows.iter()
                .any(|row| row.action == BoardCardAction::Delete && row.enabled)
        );
    }

    fn key(repo: &str, id: &str) -> RunKey {
        RunKey {
            repo: PathBuf::from(repo),
            id: id.to_owned(),
        }
    }

    /// Two driving cards in one frame used to animate under one id, so only the
    /// first was a node of its own and no probe could address the second. The
    /// id names the run.
    #[test]
    fn two_running_cards_do_not_share_a_spinner_id() {
        let first = spinner_id(&key("/tmp/repo-a", "demo"));
        let second = spinner_id(&key("/tmp/repo-a", "other"));
        let elsewhere = spinner_id(&key("/tmp/repo-b", "demo"));
        assert_ne!(first, second);
        assert_ne!(first, elsewhere);
        assert_ne!(second, elsewhere);
        assert_eq!(first, spinner_id(&key("/tmp/repo-a", "demo")));
        assert!(first.starts_with("flow-run-row-spinner-"), "{first}");
    }

    /// The status span is one element across both branches, so its id must not
    /// carry the branch either.
    #[test]
    fn the_status_span_is_named_for_the_run_and_not_its_branch() {
        assert_eq!(
            status_id(&key("/tmp/repo-a", "demo")),
            "flow-run-status-repo-a-demo"
        );
        assert_ne!(
            status_id(&key("/tmp/repo-a", "demo")),
            status_id(&key("/tmp/repo-a", "other"))
        );
    }

    /// The running line's animation id is per card as well.
    #[test]
    fn running_lines_are_named_for_their_run() {
        let first = running_line_id(&key("/tmp/repo-a", "demo"));
        let second = running_line_id(&key("/tmp/repo-a", "other"));
        assert_ne!(first, second);
        assert!(first.starts_with("flow-card-running-line-"), "{first}");
    }

    #[test]
    fn filter_options_match_rendered_selectors_and_selected_index() {
        let options = filter_options();
        let selectors: Vec<String> = options.iter().map(|choice| choice.selector()).collect();
        assert_eq!(
            selectors,
            vec![
                "flow-filter-attention-first",
                "flow-filter-all",
                "flow-filter-need",
                "flow-filter-running",
                "flow-filter-landed",
                "flow-filter-archived",
            ]
        );
        for choice in &options {
            let (attention, filter) = match choice {
                FilterChoice::AttentionFirst => (true, RunFilter::All),
                FilterChoice::Filter(filter) => (false, *filter),
            };
            assert!(choice.is_selected(attention, filter));
            let index = filter_choice_index(attention, filter);
            assert_eq!(options[index], *choice);
        }
        assert_eq!(filter_choice_index(true, RunFilter::Running), 0);
    }
}
