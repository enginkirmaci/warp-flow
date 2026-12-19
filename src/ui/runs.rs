//! The Runs section's list pane: the real repository scope list.
//!
//! The pane carries the section's header — "Runs", Refresh, the one filled
//! primary New run — and the real "N runs across M repositories" line. Below
//! it the default All Repos row shows the unfiltered total and the attention-
//! first state summary in words; then the Favorites and Repositories bands of
//! the configured repositories. A repository row carries its star, name with
//! the latest age, and states as icon + full word + count; a repository with no
//! runs still appears with "No runs yet", and a repository that did not scan
//! keeps its row with the note. Starring toggles the persisted favorites
//! setting; clicking a repository narrows the board and names it; clicking All
//! Repos clears the scope. The Runs list keeps every repository under a filter
//! or query, while its summaries stay unfiltered totals.
//!
//! The list owns its keyboard cursor: Up/Down walk the scope rows (All Repos
//! included), Home/End go to the ends and Enter activates the row. Tab and
//! Shift+Tab hand the focus to the board; the board's arrows stay with the
//! cards.

use std::path::PathBuf;

use gpui::prelude::*;
use gpui::{
    AnyElement, Context, FontWeight, KeyDownEvent, MouseButton, SharedString, Window, div, px,
};
use gpui_kit::TestSupportExt as _;
use warpui_kit_core::list_nav::{self, ListKey};
use warpui_kit_core::pane_nav;
use warpui_kit_core::tooltip::tooltip_text;
use warpui_kit_core::{A11y as _, controls, icon, shell};

use crate::store::{Column, RepoView, RunFilter};
use crate::theme;
use crate::ui::board_model::state_summary;
use crate::ui::new_run;
use crate::ui::plural;
use crate::ui::window::FlowApp;

/// The Runs list pane: the header, the scope rows and the resize edge.
impl FlowApp {
    pub(crate) fn render_runs_pane(
        &mut self,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        self.pane_nav.register(&self.runs_list_focus);
        let focused = self.runs_list_focus.is_focused(window);
        let (favorites, rest) = self.scope_parts();
        let total = self.snapshot.run_count(None);
        let repositories = self.snapshot.repos.len();
        let summary = format!(
            "{} across {}",
            plural(total, "run"),
            repositories_word(repositories)
        );
        let targets = self.scope_targets();
        let cursor = Some(
            self.scope_cursor
                .clone()
                .filter(|path| targets.contains(&Some(path.clone())))
                .or_else(|| {
                    self.selected_repo
                        .clone()
                        .filter(|path| targets.contains(&Some(path.clone())))
                }),
        );

        let head = div()
            .debug_selector(|| "flow-runs-head".into())
            .flex_shrink_0()
            .flex()
            .flex_col()
            .gap(px(6.))
            .px(px(16.))
            .pt(px(15.))
            .pb(px(12.))
            .border_b_1()
            .border_color(theme::hairline())
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .child(
                        div()
                            .debug_selector(|| "flow-runs-title".into())
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_size(px(theme::font_list_title()))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(theme::text())
                            .child("Runs"),
                    )
                    .child(
                        controls::icon_button("flow-runs-refresh", "Refresh the runs")
                            .debug_selector(|| "flow-runs-refresh".into())
                            .on_click(cx.listener(|this, _, _, cx| this.refresh_now(cx)))
                            .child(icon(
                                "icons/icon-refresh.svg",
                                px(theme::icon_small()),
                                theme::text_muted(),
                            )),
                    )
                    .child(new_run::button(self, cx)),
            )
            .child(
                div()
                    .id("flow-runs-summary")
                    .debug_selector(|| "flow-runs-summary".into())
                    .role(gpui::Role::Status)
                    .aria_label(summary.clone())
                    .test_support()
                    .text_size(px(theme::font_sub()))
                    .text_color(theme::text_muted())
                    .child(summary),
            );

        let mut rows = div()
            .id("flow-runs-scroll")
            .debug_selector(|| "flow-runs-scroll".into())
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .track_scroll(&self.rail_scroll)
            .child(self.render_scope_all_row(&cursor, focused, cx));
        if !favorites.is_empty() {
            rows = rows.child(band(
                "Favorites",
                favorites.len(),
                "flow-runs-band-favorites",
            ));
            for repo in favorites {
                rows = rows.child(self.render_scope_repo_row(repo, &cursor, focused, cx));
            }
        }
        if !rest.is_empty() {
            rows = rows.child(band(
                "Repositories",
                rest.len(),
                "flow-runs-band-repositories",
            ));
            for repo in rest {
                rows = rows.child(self.render_scope_repo_row(repo, &cursor, focused, cx));
            }
        }

        shell::list_pane(shell::clamp_list_width(self.list_width))
            .id("flow-runs-pane")
            .debug_selector(|| "flow-list".into())
            .relative()
            .track_focus(&self.runs_list_focus)
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                this.handle_scope_key(event, window, cx);
            }))
            .child(head)
            .child(rows)
            .child(crate::ui::repos::resize_bar(cx))
            .into_any_element()
    }

    /// The configured repositories split into the Favorites band (in favorites
    /// order) and the Repositories band (in configured scan order).
    fn scope_parts(&self) -> (Vec<&RepoView>, Vec<&RepoView>) {
        let favorites: Vec<&RepoView> = self
            .settings
            .favorites
            .iter()
            .filter_map(|path| self.snapshot.repo(path))
            .collect();
        let rest: Vec<&RepoView> = self
            .snapshot
            .repos
            .iter()
            .filter(|repo| !favorites.iter().any(|favorite| favorite.path == repo.path))
            .collect();
        (favorites, rest)
    }

    /// The selectable scope rows in rendered order; `None` is All Repos.
    fn scope_targets(&self) -> Vec<Option<PathBuf>> {
        let (favorites, rest) = self.scope_parts();
        let mut targets = vec![None];
        targets.extend(favorites.into_iter().map(|repo| Some(repo.path.clone())));
        targets.extend(rest.into_iter().map(|repo| Some(repo.path.clone())));
        targets
    }

    /// One scope row: every run at once, the default scope.
    fn render_scope_all_row(
        &self,
        cursor: &Option<Option<PathBuf>>,
        focused: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let selected = self.selected_repo.is_none();
        let total = self.snapshot.run_count(None);
        let counts = state_summary(self.snapshot.runs());
        let label = if counts.is_empty() {
            format!("All Repos, {}", plural(total, "run"))
        } else {
            format!(
                "All Repos, {}, {}",
                plural(total, "run"),
                state_phrase(&counts)
            )
        };
        let is_cursor = focused && cursor.as_ref().is_some_and(|cursor| cursor.is_none());
        let row = shell::list_row(SharedString::from("flow-runs-all"), selected)
            .debug_selector(|| "flow-runs-all".into())
            .a11y_button(label)
            .test_support()
            .flex()
            .flex_col()
            .justify_center()
            .gap(px(2.))
            .h(px(theme::scaled(theme::ROW_HEIGHT)))
            .pr(px(16.))
            .py(px(10.))
            .w_full()
            .border_b_1()
            .border_color(theme::hairline())
            .when(is_cursor && !selected, |row| row.bg(theme::raised()))
            .on_click(cx.listener(|this, _, window, cx| {
                this.select_repo(None, window, cx);
            }))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .child(
                        div()
                            .flex_shrink_0()
                            .flex()
                            .items_center()
                            .justify_center()
                            .w(px(22.))
                            .child(icon(
                                "icons/icon-repos.svg",
                                px(theme::icon_medium()),
                                theme::text_muted(),
                            )),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_size(px(theme::font_name()))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(theme::text())
                            .child("All Repos"),
                    )
                    .child(
                        div()
                            .debug_selector(|| "flow-runs-all-count".into())
                            .flex_shrink_0()
                            .text_size(px(theme::font_row_meta()))
                            .text_color(theme::text_muted())
                            .child(plural(total, "run")),
                    ),
            )
            .child(stats_line(&counts));
        row.into_any_element()
    }

    /// One real repository row: star, name, latest age, states or the no-runs
    /// word, and the scan note when the repository could not be read.
    fn render_scope_repo_row(
        &self,
        repo: &RepoView,
        cursor: &Option<Option<PathBuf>>,
        focused: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let selected = self.selected_repo.as_deref() == Some(repo.path.as_path());
        let path = repo.path.clone();
        let selector = format!("flow-runs-repo-{}", repo.name);
        let star_selector = format!("flow-runs-star-{}", repo.name);
        let age_selector = format!("flow-runs-repo-age-{}", repo.name);
        let empty_selector = format!("flow-runs-repo-empty-{}", repo.name);
        let note_selector = format!("flow-runs-repo-note-{}", repo.name);
        let starred = self.settings.is_favorite(&repo.path);
        let star_label = if starred {
            format!("Remove {} from favorites", repo.name)
        } else {
            format!("Add {} to favorites", repo.name)
        };
        let counts = repo.state_counts();
        let states = if counts.is_empty() {
            "No runs yet".to_owned()
        } else {
            state_phrase(&counts)
        };
        let mut label = format!(
            "{}, {}, {}, {}",
            repo.name,
            plural(repo.runs.len(), "run"),
            states,
            if starred {
                "favorite"
            } else {
                "not a favorite"
            }
        );
        if let Some(note) = &repo.note {
            label.push_str(", ");
            label.push_str(note);
        }
        let is_cursor = focused
            && cursor
                .as_ref()
                .is_some_and(|cursor| cursor.as_deref() == Some(repo.path.as_path()));
        let star_path = repo.path.clone();

        let mut row = shell::list_row(SharedString::from(selector.clone()), selected)
            .debug_selector({
                let selector = selector.clone();
                move || selector.clone()
            })
            .a11y_button(label)
            .test_support()
            .flex()
            .flex_col()
            .gap(px(3.))
            .min_h(px(theme::scaled(theme::ROW_HEIGHT)))
            .pr(px(16.))
            .py(px(10.))
            .w_full()
            .border_b_1()
            .border_color(theme::hairline())
            .when(is_cursor && !selected, |row| row.bg(theme::raised()))
            .on_click(cx.listener(move |this, _, window, cx| {
                this.select_repo(Some(path.clone()), window, cx);
            }))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(6.))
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
                            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                            .on_click(cx.listener(move |this, _, _, cx| {
                                cx.stop_propagation();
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
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_size(px(theme::font_name()))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(theme::text())
                            .child(repo.name.clone()),
                    )
                    .when_some(repo.newest_age(), |line, age| {
                        line.child(
                            div()
                                .debug_selector(move || age_selector.clone())
                                .flex_shrink_0()
                                .text_size(px(theme::font_row_meta()))
                                .text_color(theme::text_muted())
                                .child(age),
                        )
                    }),
            );
        if counts.is_empty() {
            row = row.child(
                div()
                    .debug_selector(move || empty_selector.clone())
                    .pl(px(28.))
                    .text_size(px(theme::font_row_meta()))
                    .text_color(theme::text_muted())
                    .child("No runs yet"),
            );
        } else {
            row = row.child(stats_line(&counts));
        }
        if let Some(note) = &repo.note {
            row = row.child(
                div()
                    .debug_selector(move || note_selector.clone())
                    .pl(px(28.))
                    .min_w_0()
                    .truncate()
                    .text_size(px(theme::font_row_meta()))
                    .text_color(theme::text_muted())
                    .child(note.clone()),
            );
        }
        row.into_any_element()
    }

    // ---- keyboard ----------------------------------------------------------

    fn handle_scope_key(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(direction) = pane_nav::direction(event) {
            if self
                .pane_nav
                .move_from(&self.runs_list_focus, direction, window, cx)
            {
                cx.stop_propagation();
            }
            return;
        }
        if let Some(key) = list_nav::list_key(event) {
            if self.move_scope_cursor(key, window, cx) {
                cx.stop_propagation();
            }
            return;
        }
        if event.keystroke.key == "escape" {
            self.close_detail(cx);
            cx.stop_propagation();
        }
    }

    /// Move the scope list's keyboard cursor over All Repos and the repository
    /// rows; Enter activates the cursor row. Left/Right are the pane move.
    fn move_scope_cursor(
        &mut self,
        key: ListKey,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let targets = self.scope_targets();
        let current = match &self.scope_cursor {
            Some(path) if targets.contains(&Some(path.clone())) => Some(path.clone()),
            None => None,
            _ => self
                .selected_repo
                .clone()
                .filter(|path| targets.contains(&Some(path.clone()))),
        };
        let index = targets
            .iter()
            .position(|target| *target == current)
            .unwrap_or(0);
        let next = match key {
            ListKey::Enter => {
                self.select_repo(current, window, cx);
                return true;
            }
            ListKey::Up
            | ListKey::Down
            | ListKey::PageUp
            | ListKey::PageDown
            | ListKey::Home
            | ListKey::End => {
                list_nav::step(Some(index), targets.len(), key, crate::ui::window::PAGE)
            }
            ListKey::Left | ListKey::Right | ListKey::Menu => None,
        };
        let Some(next) = next else {
            return false;
        };
        if next != index {
            let target = targets[next].clone();
            self.scope_cursor = target.clone();
            let child = self.scope_child_index(&target);
            self.rail_scroll.scroll_to_item(child);
            cx.notify();
        }
        true
    }

    /// The index of a scope target among the scroll container's direct
    /// children (All Repos, bands and rows), so the list can reveal it.
    fn scope_child_index(&self, target: &Option<PathBuf>) -> usize {
        let Some(path) = target else {
            return 0;
        };
        let (favorites, rest) = self.scope_parts();
        let mut index = 1;
        if !favorites.is_empty() {
            if let Some(position) = favorites
                .iter()
                .position(|repo| repo.path.as_path() == path.as_path())
            {
                return index + 1 + position;
            }
            index += 1 + favorites.len();
        }
        if !rest.is_empty()
            && let Some(position) = rest
                .iter()
                .position(|repo| repo.path.as_path() == path.as_path())
        {
            return index + 1 + position;
        }
        index
    }
}

/// The words for one state summary, attention first, joined for a label:
/// `1 waiting on you, 2 running`.
fn state_phrase(counts: &[(Column, usize)]) -> String {
    counts
        .iter()
        .map(|(column, count)| format!("{count} {}", column.state_word()))
        .collect::<Vec<_>>()
        .join(", ")
}

/// `1 repository`, `3 repositories`: the list header's one plural.
fn repositories_word(count: usize) -> String {
    if count == 1 {
        "1 repository".to_owned()
    } else {
        format!("{count} repositories")
    }
}

/// The second line of a scope row: every non-zero state as its icon, full word
/// and count in the lane's hue, or the one quiet line when there is no work.
fn stats_line(counts: &[(Column, usize)]) -> AnyElement {
    let mut line = div()
        .flex()
        .flex_wrap()
        .items_center()
        .gap(px(10.))
        .pl(px(28.))
        .text_size(px(theme::font_row_meta()))
        .text_color(theme::text_muted());
    if counts.is_empty() {
        return line.child("No runs yet").into_any_element();
    }
    for (column, count) in counts {
        let hue = state_hue(*column);
        line = line.child(
            div()
                .flex()
                .items_center()
                .gap(px(4.))
                .text_color(hue)
                .child(icon(state_icon(*column), px(theme::icon_tiny()), hue))
                .child(format!("{count} {}", column.state_word())),
        );
    }
    line.into_any_element()
}

/// One band over a group of rows: its word and its count.
fn band(label: &str, count: usize, selector: &'static str) -> AnyElement {
    div()
        .debug_selector(move || selector.into())
        .flex()
        .items_center()
        .gap(px(8.))
        .h(px(34.))
        .px(px(16.))
        .bg(theme::surface())
        .text_size(px(theme::font_label()))
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(theme::text_dim())
        .child(icon(
            "icons/icon-chevron-down.svg",
            px(theme::icon_small()),
            theme::text_muted(),
        ))
        .child(label.to_owned())
        .child(div().flex_1())
        .child(
            div()
                .font_weight(FontWeight::MEDIUM)
                .text_color(theme::text_muted())
                .child(format!("{count}")),
        )
        .into_any_element()
}

/// One lane's hue: the two states that need a person carry one, the rest stay
/// quiet.
pub(crate) fn state_hue(column: Column) -> gpui::Rgba {
    match column {
        Column::Waiting => theme::CHANGES,
        Column::Blocked => theme::DANGER,
        Column::Running => theme::BEHIND,
        Column::Merged => theme::OK,
        Column::Ready | Column::Triage | Column::Paused => theme::text_muted(),
    }
}

/// The lane's mark: the icon a state keeps everywhere in the family.
pub(crate) fn state_icon(column: Column) -> &'static str {
    match column {
        Column::Triage => "icons/icon-box.svg",
        Column::Ready => "icons/icon-play.svg",
        Column::Running => "icons/icon-arc.svg",
        Column::Waiting => "icons/icon-shield.svg",
        Column::Blocked => "icons/icon-close.svg",
        Column::Paused => "icons/icon-pause.svg",
        Column::Merged => "icons/icon-check.svg",
    }
}

/// Whether this window's engine is driving `key`'s run right now: the card
/// says so with a spinner and the verb.
impl FlowApp {
    pub(crate) fn driving(&self, key: &crate::store::RunKey) -> bool {
        self.snapshot
            .find(key)
            .and_then(|run| self.host_snapshot.run(&run.dir))
            .is_some_and(|host_run| host_run.phase.is_driving())
    }
}

/// The filter menu's icon.
impl RunFilter {
    pub(crate) fn icon(self) -> &'static str {
        match self {
            Self::All => "icons/icon-list.svg",
            Self::Need => "icons/icon-shield.svg",
            Self::Running => "icons/icon-arc.svg",
            Self::Landed => "icons/icon-check.svg",
        }
    }
}
