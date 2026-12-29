//! The Repos section's list pane: the repositories under a compact header,
//! Warp Station's segmented repository scope and a compact sort trigger, with Favorites first
//! and the rest after; band headers appear only when both groups are present.
//! It has no All Repos row; that scope door belongs to the Runs list.
//!
//! A repository row shows the star, the name, the newest age and a focused
//! signal line of actionable warp-flow facts: waiting/blocked counts, flow
//! count and `uncommitted` only when the tree is dirty. A clean tree draws
//! nothing. The list is where a repository is added,
//! starred, archived or forgotten. A right-click or Menu key opens the row
//! menu; the existing hover Open in Station and Forget affordances stay. Forget
//! takes two presses (the first arms the row) and never touches the folder on
//! disk. The row selects the repository, which is what the repository flow
//! view reads. The Runs section has its own scope list sharing the same filter,
//! sort, archive and row menu.
//!
//! The pane's frame, its resize bar and its `+` Add-repository entry are the
//! family's list pane, shared with the runs list ([`crate::ui::runs`]).

use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::rc::Rc;

use gpui::prelude::*;
use gpui::{
    Anchor, AnyElement, App, ClipboardItem, Context, FontWeight, KeyDownEvent, MouseButton,
    MouseDownEvent, SharedString, Window, anchored, deferred, div, point, px,
};
use gpui_kit::TestSupportExt as _;
use gpui_kit::base::ElementExt as _;
use warpui_kit_core::list_nav::{self, ListKey};
use warpui_kit_core::tooltip::tooltip_text;
use warpui_kit_core::{A11y as _, controls, icon, shell};

use crate::store::{self, Column};
use crate::theme;
use crate::ui::plural;
use crate::ui::search;
use crate::ui::window::FlowApp;

/// The name a row's group gets, so its children can react to the row's hover.
const ROW_GROUP: &str = "flow-repo-row";

/// The actions in a repository row's context menu, in render order. Keyboard
/// cursor and rendered rows both come from this one list so they never drift.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum RepoMenuAction {
    OpenStation,
    OpenFlows,
    CopyPath,
    Archive,
    Remove,
}

impl RepoMenuAction {
    pub(crate) const ALL: [Self; 5] = [
        Self::OpenStation,
        Self::OpenFlows,
        Self::CopyPath,
        Self::Archive,
        Self::Remove,
    ];
}

struct RepoMenuRowSpec {
    selector: &'static str,
    label: String,
    glyph: &'static str,
    ink_danger: bool,
    destructive: bool,
}

fn repo_menu_row_spec(
    action: RepoMenuAction,
    archived: bool,
    remove_armed: bool,
) -> RepoMenuRowSpec {
    match action {
        RepoMenuAction::OpenStation => RepoMenuRowSpec {
            selector: "flow-repo-menu-open-station",
            label: "Open in Station".into(),
            glyph: "icons/icon-external.svg",
            ink_danger: false,
            destructive: false,
        },
        RepoMenuAction::OpenFlows => RepoMenuRowSpec {
            selector: "flow-repo-menu-open-flows",
            label: "Open flows".into(),
            glyph: "icons/icon-flow.svg",
            ink_danger: false,
            destructive: false,
        },
        RepoMenuAction::CopyPath => RepoMenuRowSpec {
            selector: "flow-repo-menu-copy-path",
            label: "Copy folder path".into(),
            glyph: "icons/icon-copy.svg",
            ink_danger: false,
            destructive: false,
        },
        RepoMenuAction::Archive => RepoMenuRowSpec {
            selector: "flow-repo-menu-archive",
            label: if archived { "Restore" } else { "Archive" }.into(),
            glyph: "icons/icon-archive.svg",
            ink_danger: false,
            destructive: false,
        },
        RepoMenuAction::Remove => RepoMenuRowSpec {
            selector: "flow-repo-menu-remove",
            label: if remove_armed {
                "Remove from repositories?"
            } else {
                "Remove from repositories"
            }
            .into(),
            glyph: "icons/icon-trash.svg",
            ink_danger: true,
            destructive: true,
        },
    }
}

/// Roving cursor for a popup menu's highlight. Up/Down wrap around the rows,
/// Home/End jump to the ends; other keys leave the cursor alone.
fn menu_cursor_step(current: usize, len: usize, key: ListKey) -> Option<usize> {
    if len == 0 {
        return None;
    }
    let current = current.min(len - 1);
    match key {
        ListKey::Up => Some(if current == 0 { len - 1 } else { current - 1 }),
        ListKey::Down => Some((current + 1) % len),
        ListKey::Home => Some(0),
        ListKey::End => Some(len - 1),
        _ => None,
    }
}

/// Popup menu cursor positions kept per `App` (C13/D3 fix without adding
/// `FlowApp` fields). The repo menu and sort menu are mutually exclusive.
#[derive(Clone, Copy, Default)]
struct MenuCursorState {
    repo: usize,
    sort: usize,
}

impl gpui::Global for MenuCursorState {}

fn read_menu_cursors(cx: &App) -> MenuCursorState {
    cx.try_global::<MenuCursorState>()
        .copied()
        .unwrap_or_default()
}

fn write_menu_cursors(cx: &mut App, cursors: MenuCursorState) {
    cx.set_global(cursors);
}

impl FlowApp {
    /// The Repos section's list pane: the compact head, the segmented
    /// repository scope, the sort icon and the visible repository rows.
    pub(crate) fn render_list_pane(
        &mut self,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let focused = self.runs_list_focus.is_focused(window);
        let width = shell::clamp_list_width(self.list_width);
        let rows = self.repo_visible_rows();
        let (favorites, rest) = self.repo_bands(&rows);
        let totals = self.repo_totals();
        // Band headers exist to tell two groups apart. A repository list with
        // only Favorites or only the rest draws its rows directly under the
        // scope instead of repeating a heading.
        let split_bands = !favorites.is_empty() && !rest.is_empty();
        let targets = self.repo_targets_for(&rows);
        let cursor = self
            .repo_cursor
            .clone()
            .filter(|path| targets.contains(path))
            .or_else(|| {
                self.selected_repo
                    .clone()
                    .filter(|path| targets.contains(path))
            })
            .or_else(|| targets.first().cloned());

        let mut list = div()
            .id("flow-list-scroll")
            .debug_selector(|| "flow-list-scroll".into())
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .track_scroll(&self.rail_scroll);

        if !favorites.is_empty() {
            if split_bands {
                list = list.child(band(
                    "Favorites",
                    favorites.len(),
                    "flow-list-band-favorites",
                ));
            }
            for repo in &favorites {
                list = list.child(self.render_repo_row(repo, focused, cursor.as_deref(), cx));
            }
        }
        if !rest.is_empty() {
            if split_bands {
                let (label, selector) = match self.repo_filter {
                    store::RepoFilter::All => ("Repositories", "flow-list-band-repositories"),
                    store::RepoFilter::Attention => (
                        store::RepoFilter::Attention.label(),
                        "flow-list-band-attention",
                    ),
                    store::RepoFilter::Favorites => ("Favorites", "flow-list-band-favorites"),
                    store::RepoFilter::Archive => ("Archive", "flow-list-band-archive"),
                };
                list = list.child(band(label, rest.len(), selector));
            }
            for repo in &rest {
                list = list.child(self.render_repo_row(repo, focused, cursor.as_deref(), cx));
            }
        }
        if favorites.is_empty() && rest.is_empty() {
            let empty = if !self.query.trim().is_empty() {
                "No repository matches this search."
            } else {
                match self.repo_filter {
                    store::RepoFilter::All => "No repositories yet.",
                    store::RepoFilter::Attention => "No repository has work yet.",
                    store::RepoFilter::Favorites => "No favorites yet.",
                    store::RepoFilter::Archive => "No archived repositories.",
                }
            };
            list = list.child(
                div()
                    .debug_selector(|| "flow-list-empty-filter".into())
                    .px(px(16.))
                    .py(px(18.))
                    .text_size(px(theme::font_sub()))
                    .text_color(theme::text_muted())
                    .child(empty),
            );
        }
        if let Some(overlay) = self.repo_sort_overlay("flow-list-", cx) {
            list = list.child(overlay);
        }

        let mut head = div()
            .debug_selector(|| "flow-list-head".into())
            .flex_shrink_0()
            .flex()
            .flex_col()
            .gap(px(8.))
            .px(px(16.))
            .pt(px(15.))
            .pb(px(11.))
            .border_b_1()
            .border_color(theme::hairline())
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(4.))
                    .child(
                        div()
                            .debug_selector(|| "flow-list-title".into())
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_size(px(theme::font_list_title()))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(theme::text())
                            .child("Repositories"),
                    )
                    .child(
                        controls::icon_button("flow-list-add", "Add a repository")
                            .debug_selector(|| "flow-list-add".into())
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.open_add_repo(window, cx);
                            }))
                            .child(icon(
                                "icons/icon-plus.svg",
                                px(theme::icon_small()),
                                theme::text_muted(),
                            )),
                    )
                    .child(
                        controls::icon_button("flow-list-refresh", "Refresh repositories")
                            .debug_selector(|| "flow-list-refresh".into())
                            .on_click(cx.listener(|this, _, _, cx| this.refresh_now(cx)))
                            .child(icon(
                                "icons/icon-refresh.svg",
                                px(theme::icon_small()),
                                theme::text_muted(),
                            )),
                    ),
            )
            .child(
                div()
                    .debug_selector(|| "flow-list-filters".into())
                    .flex()
                    .items_center()
                    .gap(px(4.))
                    .child(div().flex_1().min_w_0().child(self.repo_scope_row(
                        "flow-list-",
                        &totals,
                        cx,
                    )))
                    .child(self.repo_sort_trigger("flow-list-", true, cx)),
            );
        head = head.child(div().debug_selector(|| "flow-list-head-end".into()));

        shell::list_pane(width)
            .id("flow-repos-pane")
            .debug_selector(|| "flow-list".into())
            .relative()
            .track_focus(&self.runs_list_focus)
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                this.handle_repo_list_key(event, window, cx);
            }))
            .child(head)
            .child(list)
            .child(resize_bar(cx))
            .into_any_element()
    }

    /// One repository row. `favorite` only decides which band it sits in; the
    /// star is read from the settings either way.
    fn render_repo_row(
        &self,
        repo: &store::RepoView,
        focused: bool,
        cursor: Option<&Path>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let selected = self.selected_repo.as_deref() == Some(repo.path.as_path());
        let armed = self.is_forget_armed(&repo.path);
        let is_cursor = focused && cursor == Some(repo.path.as_path());
        // The row's place in the configured list: the settings keep the order
        // the scan reads, and the affordance's selector is that index. A plain
        // comparison, not `same_path`: this runs in the frame, which must never
        // touch the filesystem.
        let index = self
            .settings
            .repos
            .iter()
            .position(|known| *known == repo.path)
            .unwrap_or_default();
        let path = repo.path.clone();
        let selector = format!("flow-repo-{}", repo.name);
        let star_selector = format!("flow-repo-star-{}", repo.name);
        let starred = self.settings.is_favorite(&repo.path);
        let archived = self.settings.is_archived(&repo.path);
        let attention = repo.wants_attention();
        let mut label = format!(
            "{}, {}, {}, {}",
            repo.name,
            plural(repo.active_runs().count(), "run"),
            plural(repo.flow_count(), "flow"),
            if attention {
                "needs attention"
            } else {
                "quiet"
            }
        );
        label.push_str(&format!(
            ", {} waiting, {} blocked",
            repo.runs
                .iter()
                .filter(|run| run.column == Column::Waiting)
                .count(),
            repo.runs
                .iter()
                .filter(|run| run.column == Column::Blocked)
                .count()
        ));
        if repo.dirty {
            label.push_str(", uncommitted changes");
        }
        if archived {
            label.push_str(", archived");
        }
        if let Some(note) = &repo.note {
            label.push_str(", ");
            label.push_str(note);
        }
        // The row's own a11y text names the affordance, and an armed row says
        // so in words: the colour change is never the only signal.
        label.push_str(", can be forgotten from this list");
        if armed {
            label.push_str(
                ", Forget armed: click it again to remove the repository from this list, \
                 or click anywhere else to cancel",
            );
        }

        let age = repo.newest_age();
        let star_path = path.clone();
        let row_path = path.clone();
        let menu_path = path.clone();
        let bounds_path = path.clone();
        let bounds = Rc::clone(&self.repo_row_bounds);
        let mut row = repo_row_frame(SharedString::from(selector.clone()), selected)
            .debug_selector(move || selector.clone())
            .a11y_button(label)
            .test_support()
            .group(ROW_GROUP)
            .when(is_cursor && !selected, |row| row.bg(theme::raised()))
            .on_prepaint(move |painted, _, _| {
                let mut all = bounds.borrow_mut();
                if let Some(entry) = all.iter_mut().find(|(known, _)| known == &bounds_path) {
                    entry.1 = painted;
                } else {
                    all.push((bounds_path.clone(), painted));
                }
            })
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |this, event: &MouseDownEvent, window, cx| {
                    cx.stop_propagation();
                    this.open_repo_menu(menu_path.clone(), event.position, window, cx);
                }),
            )
            .on_click(cx.listener(move |this, _, window, cx| {
                this.select_repo(Some(row_path.clone()), window, cx);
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
                            .role(gpui::Role::Button)
                            .aria_label(if starred {
                                "Remove from favorites"
                            } else {
                                "Add to favorites"
                            })
                            .flex_shrink_0()
                            .flex()
                            .items_center()
                            .justify_center()
                            .w(px(22.))
                            .h(px(22.))
                            .rounded(px(6.))
                            .cursor_pointer()
                            .hover(|style| style.bg(theme::raised()))
                            .tooltip(tooltip_text(if starred {
                                "Remove from favorites"
                            } else {
                                "Add to favorites"
                            }))
                            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                            .on_mouse_down(MouseButton::Right, |_, _, cx| cx.stop_propagation())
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
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_size(px(theme::font_name()))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(theme::text())
                            .child(repo.name.clone()),
                    )
                    .when_some(age, |line, age| {
                        line.child(
                            div()
                                .flex_shrink_0()
                                .text_size(px(theme::font_row_meta()))
                                .text_color(theme::text_muted())
                                .child(age),
                        )
                    }),
            )
            .child(repo_signal_line(repo));
        row = row.child(hover_station(
            &format!("flow-repo-station-{}", repo.name),
            Some(repo.root.clone().unwrap_or_else(|| repo.path.clone())),
            cx,
        ));
        row = row.child(forget_affordance(
            index,
            &repo.name,
            repo.path.clone(),
            selected,
            armed,
            cx,
        ));
        let mut tip = store::display_path(&repo.path);
        if let Some(note) = &repo.note {
            tip.push_str(" · ");
            tip.push_str(note);
        } else if repo.dirty {
            tip.push_str(" · uncommitted changes");
        }
        row = row.tooltip(tooltip_text(tip));
        row.into_any_element()
    }

    /// The visible rows for the active filter and sort. `apply_query` is the
    /// Repos list's name/path search; the Runs sidebar keeps every repository
    /// in its scope list while its search filters the run cards instead.
    pub(crate) fn repo_rows(&self, apply_query: bool) -> Vec<&store::RepoView> {
        let mut rows: Vec<&store::RepoView> = self
            .snapshot
            .repos
            .iter()
            .filter(|repo| match self.repo_filter {
                store::RepoFilter::All => !self.settings.is_archived(&repo.path),
                store::RepoFilter::Attention => {
                    !self.settings.is_archived(&repo.path) && repo.wants_attention()
                }
                store::RepoFilter::Favorites => {
                    !self.settings.is_archived(&repo.path) && self.settings.is_favorite(&repo.path)
                }
                store::RepoFilter::Archive => self.settings.is_archived(&repo.path),
            })
            .filter(|repo| {
                !apply_query || search::matches_repository(&repo.name, &repo.path, &self.query)
            })
            .collect();
        rows.sort_by(|left, right| self.compare_repos(left, right));
        rows
    }

    /// The Repos list's visible rows: the active filter, query and sort.
    fn repo_visible_rows(&self) -> Vec<&store::RepoView> {
        self.repo_rows(true)
    }

    pub(crate) fn compare_repos(
        &self,
        left: &store::RepoView,
        right: &store::RepoView,
    ) -> std::cmp::Ordering {
        let name = |repo: &store::RepoView| repo.name.to_lowercase();
        match self.repo_sort {
            store::RepoSort::AttentionFirst => right
                .wants_attention()
                .cmp(&left.wants_attention())
                .then_with(|| right.newest_updated().cmp(&left.newest_updated()))
                .then_with(|| name(left).cmp(&name(right))),
            store::RepoSort::Updated => right
                .newest_updated()
                .cmp(&left.newest_updated())
                .then_with(|| name(left).cmp(&name(right))),
            store::RepoSort::Name => name(left).cmp(&name(right)),
        }
    }

    pub(crate) fn repo_bands<'a>(
        &self,
        rows: &[&'a store::RepoView],
    ) -> (Vec<&'a store::RepoView>, Vec<&'a store::RepoView>) {
        let mut favorites = Vec::new();
        let mut rest = Vec::new();
        for repo in rows {
            if self.settings.is_favorite(&repo.path) {
                favorites.push(*repo);
            } else {
                rest.push(*repo);
            }
        }
        (favorites, rest)
    }

    pub(crate) fn repo_totals(&self) -> RepoTotals {
        let active: Vec<&store::RepoView> = self.active_repos().collect();
        RepoTotals {
            active: active.len(),
            attention: active.iter().filter(|repo| repo.wants_attention()).count(),
            dirty: active.iter().filter(|repo| repo.dirty).count(),
            favorites: active
                .iter()
                .filter(|repo| self.settings.is_favorite(&repo.path))
                .count(),
            archived: self
                .snapshot
                .repos
                .iter()
                .filter(|repo| self.settings.is_archived(&repo.path))
                .count(),
        }
    }

    /// Warp Station's segmented repository scope: one trough of the four
    /// segments, each with its live count, always drawn even at zero so the
    /// whole control stays in place. Both repository lists draw this.
    pub(crate) fn repo_scope_row(
        &self,
        prefix: &str,
        totals: &RepoTotals,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        div()
            .flex()
            .flex_row()
            .flex_wrap()
            .items_center()
            .gap_0p5()
            .min_h(px(36.))
            .p(px(3.))
            .rounded(px(8.))
            .bg(theme::well())
            .children(
                store::RepoFilter::ALL.map(|filter| {
                    self.repo_scope_segment(filter, totals.count(filter), prefix, cx)
                }),
            )
            .into_any_element()
    }

    pub(crate) fn repo_scope_segment(
        &self,
        filter: store::RepoFilter,
        count: usize,
        prefix: &str,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let selected = self.repo_filter == filter;
        let selector = format!("{prefix}filter-{}", filter.key());
        // The count is part of the name but never of the word: a screen reader
        // hears "Favorites, 1", never a sentence that reads "Favorites one".
        let aria = format!("{}, {count}", filter.label());
        div()
            .id(SharedString::from(selector.clone()))
            .debug_selector(move || selector.clone())
            .aria_label(aria)
            .test_support()
            .flex()
            .flex_shrink_0()
            .flex_row()
            .items_center()
            .gap(px(5.))
            .h(px(30.))
            .px(px(7.))
            .rounded(px(6.))
            .cursor_pointer()
            .tab_index(0)
            .focus_visible(|style| style.bg(theme::raised()))
            .text_size(px(theme::font_row_meta()))
            .font_weight(FontWeight::MEDIUM)
            .when(selected, |segment| {
                segment
                    .bg(theme::raised())
                    .text_color(theme::text())
                    .font_weight(FontWeight::SEMIBOLD)
            })
            .when(!selected, |segment| {
                segment
                    .text_color(theme::text_dim())
                    .hover(|style| style.text_color(theme::text()))
            })
            .on_click(cx.listener(move |this, _, _, cx| this.set_repo_filter(filter, cx)))
            .on_key_down(cx.listener(move |this, event: &KeyDownEvent, _, cx| {
                if matches!(event.keystroke.key.as_str(), "enter" | "space" | " ") {
                    this.set_repo_filter(filter, cx);
                    cx.stop_propagation();
                }
            }))
            .child(filter.label())
            // A quiet badge, not part of the word: the segment keeps its
            // selection even at 0, so clicking it again leaves.
            .child(
                div()
                    .debug_selector(|| "flow-chip-count".into())
                    .flex_shrink_0()
                    .text_color(if selected {
                        theme::accent_ink()
                    } else {
                        theme::text_muted()
                    })
                    .child(format!("{count}")),
            )
            .into_any_element()
    }

    pub(crate) fn repo_sort_trigger(
        &self,
        prefix: &str,
        compact: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let anchor = Rc::clone(&self.repo_sort_anchor);
        let open = self.repo_sort_open;
        let label = self.repo_sort.label().to_owned();
        let aria = if compact {
            format!("Sort repositories: {label}")
        } else {
            // The wide trigger reads "Sort: Attention first" on screen, like
            // Warp Station's tools row; the compact icon keeps the word
            // "repositories" because it has no visible caption.
            format!("Sort: {label}")
        };
        let selector = format!("{prefix}sort-trigger");
        let mut trigger = div()
            .id(SharedString::from(selector.clone()))
            .debug_selector(move || selector.clone())
            .a11y_button(aria)
            .test_support()
            .flex()
            .items_center()
            .rounded(px(theme::scaled(6.)))
            .cursor_pointer()
            .tab_index(0)
            .track_focus(&self.repo_sort_focus)
            .focus_visible(|style| style.bg(theme::raised()))
            .when(open, |trigger| trigger.bg(theme::raised()))
            .hover(|style| style.bg(theme::raised()))
            .on_prepaint(move |bounds, _, _| {
                *anchor.borrow_mut() = Some(bounds);
            })
            .on_click(cx.listener(move |this, _, window, cx| {
                this.repo_sort_open = !open;
                this.repo_menu = None;
                if this.repo_sort_open {
                    this.reset_sort_menu_cursor(cx);
                    window.focus(&this.repo_menu_focus, cx);
                } else {
                    window.focus(&this.repo_sort_focus, cx);
                }
                cx.notify();
            }))
            .on_key_down(cx.listener(move |this, event: &KeyDownEvent, window, cx| {
                if event.keystroke.key == "escape" && this.repo_sort_open {
                    this.repo_sort_open = false;
                    window.focus(&this.repo_sort_focus, cx);
                    cx.notify();
                    cx.stop_propagation();
                } else if matches!(
                    event.keystroke.key.as_str(),
                    "enter" | "space" | " " | "down"
                ) {
                    this.repo_sort_open = if event.keystroke.key == "down" {
                        true
                    } else {
                        !open
                    };
                    this.repo_menu = None;
                    if this.repo_sort_open {
                        this.reset_sort_menu_cursor(cx);
                        window.focus(&this.repo_menu_focus, cx);
                    } else {
                        window.focus(&this.repo_sort_focus, cx);
                    }
                    cx.notify();
                    cx.stop_propagation();
                }
            }));
        if compact {
            trigger = trigger
                .justify_center()
                .gap(px(2.))
                .h(px(theme::scaled(24.)))
                .w(px(theme::scaled(24.)))
                .text_color(theme::text())
                .tooltip(tooltip_text(format!("Sort: {label}")))
                .child(icon(
                    "icons/icon-list.svg",
                    px(theme::icon_small()),
                    theme::text_muted(),
                ))
                .child(icon(
                    "icons/icon-chevron-down.svg",
                    px(theme::icon_tiny()),
                    theme::text_muted(),
                ));
        } else {
            trigger = trigger
                .flex_shrink_0()
                .gap(px(6.))
                .h(px(30.))
                .px(px(10.))
                .text_size(px(theme::font_meta()))
                .text_color(theme::text_dim())
                .child("Sort:")
                .child(
                    div()
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(theme::text())
                        .child(label),
                )
                .child(icon(
                    "icons/icon-chevron-down.svg",
                    px(theme::icon_tiny()),
                    theme::text_muted(),
                ));
        }
        trigger.into_any_element()
    }

    /// The sort menu's card: one checked row per order.
    fn render_repo_sort_menu(&self, prefix: &str, cx: &mut Context<Self>) -> AnyElement {
        let menu_selector = format!("{prefix}sort-menu");
        let menu_id = format!("{prefix}sort-menu");
        let sort_cursor = self.sort_menu_cursor(cx);
        let mut menu = controls::popover_card()
            .id(SharedString::from(menu_id))
            .debug_selector(move || menu_selector.clone())
            .role(gpui::Role::Menu)
            .aria_label("Sort repositories")
            .w(px(200.))
            .flex()
            .flex_col()
            .gap(px(2.))
            .occlude()
            .when(self.repo_menu.is_none(), |menu| {
                menu.track_focus(&self.repo_menu_focus)
            })
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                this.handle_sort_menu_key(event, window, cx);
            }))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_mouse_down_out(cx.listener(|this, _, _, cx| {
                this.repo_sort_open = false;
                cx.notify();
            }));
        for (index, sort) in store::RepoSort::ALL.into_iter().enumerate() {
            let active = self.repo_sort == sort;
            let highlighted = index == sort_cursor;
            let selector = format!("{prefix}sort-{}", sort.key());
            // Warp Station's sort rows: the word alone, the active order
            // marked by the arrow at the right edge.
            menu = menu.child(
                div()
                    .id(SharedString::from(selector.clone()))
                    .debug_selector(move || selector.clone())
                    .a11y_toggle(sort.label(), active)
                    .cursor_pointer()
                    .tab_index(0)
                    .rounded(px(6.))
                    .h(px(32.))
                    .px(px(8.))
                    .flex()
                    .items_center()
                    .justify_between()
                    .text_size(px(theme::font_control()))
                    .text_color(theme::text())
                    .hover(|row| row.bg(theme::HOVER))
                    .focus_visible(|row| row.bg(theme::HOVER))
                    .when(highlighted, |row| row.bg(theme::HOVER))
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.choose_repo_sort(sort, window, cx);
                    }))
                    .on_key_down(cx.listener(move |this, event: &KeyDownEvent, window, cx| {
                        if event.keystroke.key == "escape" {
                            this.repo_sort_open = false;
                            window.focus(&this.repo_sort_focus, cx);
                            cx.notify();
                            cx.stop_propagation();
                        } else if matches!(event.keystroke.key.as_str(), "enter" | "space" | " ") {
                            this.choose_repo_sort(sort, window, cx);
                            cx.stop_propagation();
                        }
                        // Arrow keys bubble up to the menu card's roving handler.
                    }))
                    .child(sort.label())
                    .when(active, |row| row.child("↓")),
            );
        }
        menu.into_any_element()
    }

    /// The anchored sort menu, when open, for either repository list.
    pub(crate) fn repo_sort_overlay(
        &self,
        prefix: &str,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        if !self.repo_sort_open {
            return None;
        }
        let anchor = (*self.repo_sort_anchor.borrow())?;
        Some(
            deferred(
                anchored()
                    .anchor(Anchor::TopLeft)
                    .position(point(
                        anchor.left(),
                        anchor.bottom() + px(theme::scaled(4.)),
                    ))
                    .snap_to_window_with_margin(px(theme::scaled(8.)))
                    .child(self.render_repo_sort_menu(prefix, cx)),
            )
            .with_priority(1)
            .into_any_element(),
        )
    }

    pub(crate) fn set_repo_filter(&mut self, filter: store::RepoFilter, cx: &mut Context<Self>) {
        // Warp Station's segmented scope is single-select: a press on the
        // active Favorites or Archive segment leaves it for All.
        self.repo_filter = if self.repo_filter == filter
            && matches!(
                filter,
                store::RepoFilter::Favorites | store::RepoFilter::Archive
            ) {
            store::RepoFilter::All
        } else {
            filter
        };
        self.repo_sort_open = false;
        self.repo_menu = None;
        let targets = self.repo_targets();
        if let Some(cursor) = self.repo_cursor.clone()
            && !targets.contains(&cursor)
        {
            self.repo_cursor = None;
        }
        cx.notify();
    }

    fn repo_targets_for(&self, rows: &[&store::RepoView]) -> Vec<PathBuf> {
        rows.iter().map(|repo| repo.path.clone()).collect()
    }

    fn repo_targets(&self) -> Vec<PathBuf> {
        let rows = self.repo_visible_rows();
        self.repo_targets_for(&rows)
    }

    /// The index of a repository target among the scroll container's direct
    /// children (bands and rows), so the list can reveal it.
    fn repo_child_index(&self, target: &Path) -> usize {
        let rows = self.repo_visible_rows();
        let (favorites, rest) = self.repo_bands(&rows);
        let split_bands = !favorites.is_empty() && !rest.is_empty();
        if let Some(position) = favorites
            .iter()
            .position(|repo| repo.path.as_path() == target)
        {
            return usize::from(split_bands) + position;
        }
        if let Some(position) = rest.iter().position(|repo| repo.path.as_path() == target) {
            let offset = if split_bands { 2 + favorites.len() } else { 0 };
            return offset + position;
        }
        0
    }

    fn handle_repo_list_key(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.repo_menu.is_some() {
            if event.keystroke.key == "escape"
                || matches!(list_nav::list_key(event), Some(ListKey::Menu))
            {
                self.close_repo_menu(window, cx);
                cx.stop_propagation();
            }
            return;
        }
        if self.repo_sort_open {
            if event.keystroke.key == "escape" {
                self.repo_sort_open = false;
                window.focus(&self.repo_sort_focus, cx);
                cx.notify();
                cx.stop_propagation();
            }
            return;
        }
        if let Some(direction) = warpui_kit_core::pane_nav::direction(event) {
            if self
                .pane_nav
                .move_from(&self.runs_list_focus, direction, window, cx)
            {
                cx.stop_propagation();
            }
            return;
        }
        if let Some(key) = list_nav::list_key(event)
            && self.move_repo_cursor(key, window, cx)
        {
            cx.stop_propagation();
        }
    }

    fn move_repo_cursor(
        &mut self,
        key: ListKey,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let targets = self.repo_targets();
        let current = self
            .repo_cursor
            .clone()
            .filter(|path| targets.contains(path))
            .or_else(|| {
                self.selected_repo
                    .clone()
                    .filter(|path| targets.contains(path))
            });
        let index = current
            .as_ref()
            .and_then(|target| targets.iter().position(|path| path == target));
        match key {
            ListKey::Enter => {
                let Some(target) = current.or_else(|| targets.first().cloned()) else {
                    return false;
                };
                self.select_repo(Some(target), window, cx);
                true
            }
            ListKey::Menu => {
                let Some(target) = current.or_else(|| targets.first().cloned()) else {
                    return false;
                };
                let at = self
                    .repo_row_bounds
                    .borrow()
                    .iter()
                    .find(|(known, _)| known == &target)
                    .map(|(_, bounds)| bounds.origin)
                    .unwrap_or_else(|| point(px(24.), px(120.)));
                self.open_repo_menu(target, at, window, cx);
                true
            }
            ListKey::Up
            | ListKey::Down
            | ListKey::PageUp
            | ListKey::PageDown
            | ListKey::Home
            | ListKey::End => {
                let Some(next) = list_nav::step(index, targets.len(), key, crate::ui::window::PAGE)
                else {
                    return false;
                };
                let target = targets[next].clone();
                self.repo_cursor = Some(target.clone());
                let child = self.repo_child_index(&target);
                self.rail_scroll.scroll_to_item(child);
                cx.notify();
                true
            }
            ListKey::Left | ListKey::Right => false,
        }
    }

    fn sort_menu_cursor(&self, cx: &App) -> usize {
        let len = store::RepoSort::ALL.len();
        read_menu_cursors(cx).sort.min(len.saturating_sub(1))
    }

    fn reset_sort_menu_cursor(&mut self, cx: &mut App) {
        let active = store::RepoSort::ALL
            .iter()
            .position(|sort| *sort == self.repo_sort)
            .unwrap_or(0);
        let mut cursors = read_menu_cursors(cx);
        cursors.sort = active;
        write_menu_cursors(cx, cursors);
    }

    fn choose_repo_sort(
        &mut self,
        sort: store::RepoSort,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.repo_sort = sort;
        self.repo_sort_open = false;
        store::Settings::update(|saved| saved.repo_sort = sort);
        window.focus(&self.repo_sort_focus, cx);
        cx.notify();
    }

    fn handle_sort_menu_key(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let len = store::RepoSort::ALL.len();
        match event.keystroke.key.as_str() {
            "escape" => {
                self.repo_sort_open = false;
                window.focus(&self.repo_sort_focus, cx);
                cx.notify();
                cx.stop_propagation();
            }
            "enter" | "space" | " " => {
                let cursor = self.sort_menu_cursor(cx);
                self.choose_repo_sort(store::RepoSort::ALL[cursor], window, cx);
                cx.stop_propagation();
            }
            "up" | "down" | "home" | "end" => {
                let key = match event.keystroke.key.as_str() {
                    "up" => ListKey::Up,
                    "down" => ListKey::Down,
                    "home" => ListKey::Home,
                    _ => ListKey::End,
                };
                if let Some(next) = menu_cursor_step(self.sort_menu_cursor(cx), len, key) {
                    let mut cursors = read_menu_cursors(cx);
                    cursors.sort = next;
                    write_menu_cursors(cx, cursors);
                }
                window.focus(&self.repo_menu_focus, cx);
                cx.notify();
                cx.stop_propagation();
            }
            _ => {}
        }
    }

    /// The context menu's row for one repository, and the overlay that catches
    /// outside clicks and Escape.
    pub(crate) fn render_repo_menu(&mut self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let menu = self.repo_menu.clone()?;
        if self.snapshot.repo(&menu.path).is_none() {
            self.repo_menu = None;
            return None;
        }
        let archived = self.settings.is_archived(&menu.path);
        let cursor = read_menu_cursors(cx)
            .repo
            .min(RepoMenuAction::ALL.len() - 1);

        let mut card = controls::popover_card()
            .id("flow-repo-menu")
            .debug_selector(|| "flow-repo-menu".into())
            .role(gpui::Role::Menu)
            .aria_label("Repository actions")
            .min_w(px(theme::scaled(220.)))
            .occlude()
            .track_focus(&self.repo_menu_focus)
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                this.handle_repo_menu_key(event, window, cx);
            }))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_mouse_down(MouseButton::Right, |_, _, cx| cx.stop_propagation());

        for (index, action) in RepoMenuAction::ALL.into_iter().enumerate() {
            if action == RepoMenuAction::Archive {
                card = card.child(
                    div()
                        .h(px(1.))
                        .mx(px(theme::scaled(4.)))
                        .my(px(theme::scaled(4.)))
                        .bg(theme::hairline()),
                );
            }
            let spec = repo_menu_row_spec(action, archived, menu.remove_armed);
            let ink = if spec.ink_danger {
                theme::DANGER
            } else {
                theme::text_dim()
            };
            let highlighted = index == cursor;
            card = card.child(
                div()
                    .rounded(px(6.))
                    .when(highlighted, |row| row.bg(theme::HOVER))
                    .child(controls::menu_row_with_icon(
                        spec.selector,
                        spec.label,
                        spec.glyph,
                        ink,
                        None,
                        spec.destructive,
                        theme::font_control(),
                        cx.listener(move |this, _, window, cx| {
                            this.activate_repo_menu_action(action, window, cx);
                        }),
                    )),
            );
        }

        let close_click = |this: &mut FlowApp,
                           _: &MouseDownEvent,
                           window: &mut Window,
                           cx: &mut Context<FlowApp>| {
            this.close_repo_menu(window, cx);
        };
        let catcher = div()
            .id("flow-repo-menu-catcher")
            .debug_selector(|| "flow-repo-menu-catcher".into())
            .absolute()
            .inset_0()
            .occlude()
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                if event.keystroke.key == "escape"
                    || matches!(list_nav::list_key(event), Some(ListKey::Menu))
                {
                    this.close_repo_menu(window, cx);
                    cx.stop_propagation();
                }
            }))
            .on_mouse_down(MouseButton::Left, cx.listener(close_click))
            .on_mouse_down(MouseButton::Right, cx.listener(close_click))
            .child(
                anchored()
                    .anchor(Anchor::TopLeft)
                    .position(menu.at)
                    .offset(point(px(6.), px(6.)))
                    .snap_to_window_with_margin(px(8.))
                    .child(card),
            );
        Some(deferred(catcher).with_priority(1).into_any_element())
    }

    pub(crate) fn open_repo_menu(
        &mut self,
        path: PathBuf,
        at: gpui::Point<gpui::Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.repo_sort_open = false;
        self.repo_menu = Some(crate::ui::window::RepoMenuState {
            path,
            at,
            remove_armed: false,
        });
        let mut cursors = read_menu_cursors(cx);
        cursors.repo = 0;
        write_menu_cursors(cx, cursors);
        window.focus(&self.repo_menu_focus, cx);
        cx.notify();
    }

    /// Close the row menu and return focus to the repository/scope list pane
    /// (both track `runs_list_focus`), so the keyboard never stays on an
    /// unmounted menu handle (D3).
    pub(crate) fn close_repo_menu(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.repo_menu.take().is_some() {
            window.focus(&self.runs_list_focus, cx);
            cx.notify();
        }
    }

    fn handle_repo_menu_key(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if event.keystroke.key == "escape"
            || matches!(list_nav::list_key(event), Some(ListKey::Menu))
        {
            self.close_repo_menu(window, cx);
            cx.stop_propagation();
            return;
        }
        if matches!(event.keystroke.key.as_str(), "enter" | "space" | " ") {
            let index = read_menu_cursors(cx)
                .repo
                .min(RepoMenuAction::ALL.len() - 1);
            self.activate_repo_menu_action(RepoMenuAction::ALL[index], window, cx);
            cx.stop_propagation();
            return;
        }
        if let Some(key) = list_nav::list_key(event)
            && matches!(
                key,
                ListKey::Up | ListKey::Down | ListKey::Home | ListKey::End
            )
        {
            let current = read_menu_cursors(cx)
                .repo
                .min(RepoMenuAction::ALL.len() - 1);
            if let Some(next) = menu_cursor_step(current, RepoMenuAction::ALL.len(), key) {
                let mut cursors = read_menu_cursors(cx);
                cursors.repo = next;
                write_menu_cursors(cx, cursors);
            }
            window.focus(&self.repo_menu_focus, cx);
            cx.notify();
            cx.stop_propagation();
        }
    }

    /// One shared action body for mouse clicks and Enter/Space on the menu
    /// cursor, so the two can never diverge.
    fn activate_repo_menu_action(
        &mut self,
        action: RepoMenuAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(menu) = self.repo_menu.clone() else {
            return;
        };
        let repo_root = self
            .snapshot
            .repo(&menu.path)
            .and_then(|repo| repo.root.clone())
            .unwrap_or_else(|| menu.path.clone());
        match action {
            RepoMenuAction::OpenStation => {
                self.close_repo_menu(window, cx);
                open_station_repo(&repo_root);
            }
            RepoMenuAction::OpenFlows => {
                let path = menu.path.clone();
                self.close_repo_menu(window, cx);
                self.open_repo_flows(path, window, cx);
            }
            RepoMenuAction::CopyPath => {
                self.close_repo_menu(window, cx);
                cx.write_to_clipboard(ClipboardItem::new_string(repo_root.display().to_string()));
                cx.notify();
            }
            RepoMenuAction::Archive => {
                let path = menu.path.clone();
                self.close_repo_menu(window, cx);
                self.toggle_archived(path, cx);
            }
            RepoMenuAction::Remove => {
                if menu.remove_armed {
                    let path = menu.path.clone();
                    self.close_repo_menu(window, cx);
                    self.forget_repository(&path, cx);
                } else if let Some(open_menu) = self.repo_menu.as_mut() {
                    open_menu.remove_armed = true;
                    let mut cursors = read_menu_cursors(cx);
                    cursors.repo = RepoMenuAction::ALL
                        .iter()
                        .position(|known| *known == RepoMenuAction::Remove)
                        .unwrap_or(0);
                    write_menu_cursors(cx, cursors);
                    window.focus(&self.repo_menu_focus, cx);
                    cx.notify();
                }
            }
        }
    }
}

/// The header's counts. Only active (non-archived) repositories feed the
/// summary and the All / Repos with work / Favorites segments; Archive has
/// its own segment.
pub(crate) struct RepoTotals {
    pub(crate) active: usize,
    pub(crate) attention: usize,
    pub(crate) dirty: usize,
    pub(crate) favorites: usize,
    pub(crate) archived: usize,
}

impl RepoTotals {
    /// The count a scope segment carries for `filter`.
    pub(crate) fn count(&self, filter: store::RepoFilter) -> usize {
        match filter {
            store::RepoFilter::All => self.active,
            store::RepoFilter::Attention => self.attention,
            store::RepoFilter::Favorites => self.favorites,
            store::RepoFilter::Archive => self.archived,
        }
    }
}

/// Open a repository in Warp Station, selecting it in the running window when
/// one exists (the new door verb) or starting Station with `--repo`.
pub(crate) fn open_station_repo(path: &Path) {
    if let Err(error) = warpui_kit_platform::sibling::open_with_args(
        "warp-station",
        &[OsStr::new("--repo"), path.as_os_str()],
    ) {
        tracing::warn!("could not open repository in warp-station: {error}");
    }
}

/// The list pane's edge: drag it between the shell's bounds, and the width is
/// remembered on release. Both lists carry it — the repositories and the runs
/// share one remembered width.
pub(crate) fn resize_bar(cx: &mut Context<FlowApp>) -> AnyElement {
    div()
        .id("flow-list-resize")
        .debug_selector(|| "flow-list-resize".into())
        .role(gpui::Role::Splitter)
        .aria_label("Resize the list")
        .cursor_col_resize()
        .absolute()
        .top_0()
        .bottom_0()
        .right(px(-3.))
        .w(px(6.))
        .occlude()
        .on_mouse_down(
            MouseButton::Left,
            cx.listener(|this, _, _, cx| {
                this.list_resizing = true;
                cx.stop_propagation();
                cx.notify();
            }),
        )
        .into_any_element()
}

/// A repository row's frame: the design's 64, the selection wash and the accent
/// edge down its left side.
fn repo_row_frame(id: impl Into<gpui::ElementId>, selected: bool) -> gpui::Stateful<gpui::Div> {
    // The family's list row owns the pointer, the hover wash and the selected
    // mark; this adds the repository row's height and its second line.
    shell::list_row(id, selected)
        .w_full()
        .min_h(px(theme::scaled(theme::ROW_HEIGHT)))
        .flex()
        .flex_col()
        .justify_center()
        .gap(px(3.))
        .pr(px(16.))
        .py(px(10.))
        .border_b_1()
        .border_color(theme::hairline())
}

/// The Repos section's signal line: the actionable warp-flow facts — the
/// waiting/blocked run counts, the flow count and an `uncommitted` mark only
/// when the tree is dirty. A clean tree is the quiet default and draws nothing.
fn repo_signal_line(repo: &store::RepoView) -> AnyElement {
    let waiting = repo
        .runs
        .iter()
        .filter(|run| run.column == Column::Waiting)
        .count();
    let blocked = repo
        .runs
        .iter()
        .filter(|run| run.column == Column::Blocked)
        .count();
    let flows = repo.flow_count();
    let mut signal = Vec::new();
    if waiting > 0 {
        signal.push(format!("{waiting} waiting"));
    }
    if blocked > 0 {
        signal.push(format!("{blocked} blocked"));
    }
    signal.push(plural(flows, "flow"));
    if repo.dirty {
        signal.push("uncommitted".to_owned());
    }
    let mut line = div()
        .id(format!("flow-repo-signals-{}", repo.name))
        .debug_selector({
            let selector = format!("flow-repo-signals-{}", repo.name);
            move || selector.clone()
        })
        .role(gpui::Role::Group)
        .aria_label(signal.join(" · "))
        .test_support()
        .flex()
        .flex_wrap()
        .items_center()
        .gap(px(10.))
        .pl(px(28.))
        .min_w_0()
        .text_size(px(theme::font_row_meta()))
        .text_color(theme::text_muted());
    if waiting > 0 {
        let hue = theme::CHANGES;
        line = line.child(
            div()
                .flex()
                .items_center()
                .gap(px(4.))
                .text_color(hue)
                .child(icon("icons/icon-shield.svg", px(theme::icon_tiny()), hue))
                .child(format!("{waiting} waiting")),
        );
    }
    if blocked > 0 {
        let hue = theme::DANGER;
        line = line.child(
            div()
                .flex()
                .items_center()
                .gap(px(4.))
                .text_color(hue)
                .child(icon("icons/icon-close.svg", px(theme::icon_tiny()), hue))
                .child(format!("{blocked} blocked")),
        );
    }
    line = line.child(
        div()
            .flex()
            .items_center()
            .gap(px(4.))
            .child(icon(
                "icons/icon-flow.svg",
                px(theme::icon_tiny()),
                theme::text_muted(),
            ))
            .child(plural(flows, "flow")),
    );
    if repo.dirty {
        let hue = theme::CHANGES;
        line = line.child(
            div()
                .flex()
                .items_center()
                .gap(px(4.))
                .text_color(hue)
                .child(icon("icons/icon-alert.svg", px(theme::icon_tiny()), hue))
                .child("uncommitted"),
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

/// The row's hover affordance: Open in Station. It is drawn muted and lifts to
/// the text colour while the row is hovered, so a quiet row stays quiet.
fn hover_station(
    selector: &str,
    repo: Option<std::path::PathBuf>,
    cx: &mut Context<FlowApp>,
) -> AnyElement {
    let selector = selector.to_owned();
    let child_selector = selector.clone();
    div()
        .id(SharedString::from(selector))
        .debug_selector(move || child_selector.clone())
        .role(gpui::Role::Button)
        .aria_label("Open in Station")
        .absolute()
        .top(px(18.))
        .right(px(12.))
        .flex()
        .items_center()
        .justify_center()
        .size(px(22.))
        .rounded(px(6.))
        .opacity(0.)
        .cursor_pointer()
        .group_hover(ROW_GROUP, |style| style.opacity(1.))
        .hover(|style| style.bg(theme::raised()))
        .tooltip(tooltip_text("Open in Station"))
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .on_click(cx.listener(move |_, _, _, _| {
            if let Some(path) = repo.as_deref() {
                open_station_repo(path);
            } else if let Err(error) = warpui_kit_platform::sibling::open("warp-station") {
                tracing::warn!("could not launch warp-station: {error}");
            }
        }))
        .child(icon(
            "icons/icon-external.svg",
            px(theme::icon_small()),
            theme::text_muted(),
        ))
        .into_any_element()
}

/// The row's quiet Forget affordance, beside Open in Station.
///
/// The list pane is the one place a repository is added or forgotten
/// (ADR-0015), so forgetting one starts here. Like Open in Station, it is
/// drawn only while the row is hovered or selected — never a bare destructive
/// button — and it takes two presses: the first arms the row and says so in
/// its label and its a11y text, the second forgets the repository through the
/// window's one remove path. The folder on disk is never touched, which the
/// tooltip says outright.
fn forget_affordance(
    index: usize,
    name: &str,
    path: std::path::PathBuf,
    selected: bool,
    armed: bool,
    cx: &mut Context<FlowApp>,
) -> AnyElement {
    // One affordance, two states: the armed frame carries the second-selector
    // name, so a probe can see that the first press only armed the row.
    let selector = if armed {
        format!("flow-list-forget-armed-{index}")
    } else {
        format!("flow-list-forget-{index}")
    };
    let id = format!("flow-list-forget-{index}");
    let label = if armed {
        format!("Click again to forget {name}; the folder on disk is untouched")
    } else {
        format!("Forget {name} from this list; the folder on disk is untouched")
    };
    let hue = if armed {
        theme::DANGER
    } else {
        theme::text_muted()
    };
    let mut chip = div()
        .id(SharedString::from(id))
        .debug_selector(move || selector.clone())
        // the arming state is a real toggle, not just a wash: a screen reader
        // hears the label change and the pressed state
        .a11y_toggle(label, armed)
        .absolute()
        // the pair is the row's action cluster; Open in Station stays rightmost
        .top(px(18.))
        .right(px(42.))
        .h(px(22.))
        .px(px(8.))
        .flex()
        .items_center()
        .gap(px(4.))
        .rounded(px(6.))
        .cursor_pointer()
        .text_size(px(theme::font_control()))
        .font_weight(FontWeight::MEDIUM)
        .text_color(hue)
        .opacity(if selected || armed { 1. } else { 0. })
        .group_hover(ROW_GROUP, |style| style.opacity(1.))
        .tooltip(tooltip_text(
            "Forget this repository from the list; the folder itself is untouched",
        ))
        // the row selects on click, so the affordance keeps its own press
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .on_click(cx.listener(move |this, _, _, cx| {
            if this.is_forget_armed(&path) {
                this.forget_repository(&path, cx);
            } else {
                this.arm_forget(&path, cx);
            }
        }))
        .child(icon("icons/icon-trash.svg", px(theme::icon_tiny()), hue));
    if armed {
        chip = chip
            .bg(theme::danger_bg())
            .border_1()
            .border_color(theme::DANGER)
            // The capture pass still sees a press that another control keeps
            // from reaching the window's root (the star and Open in Station
            // both stop their own), so an armed row disarms wherever a press
            // lands outside the affordance.
            .on_mouse_down_out(cx.listener(|this, _, _, cx| this.disarm_forget(cx)));
    } else {
        chip = chip.hover(|style| style.bg(theme::raised()));
    }
    chip.child(if armed { "Click again" } else { "Forget" })
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn menu_cursor_steps_wrap_and_jump_to_the_ends() {
        let len = RepoMenuAction::ALL.len();
        assert_eq!(menu_cursor_step(0, 0, ListKey::Down), None);
        assert_eq!(menu_cursor_step(0, len, ListKey::Down), Some(1));
        assert_eq!(menu_cursor_step(len - 1, len, ListKey::Down), Some(0));
        assert_eq!(menu_cursor_step(0, len, ListKey::Up), Some(len - 1));
        assert_eq!(menu_cursor_step(2, len, ListKey::Home), Some(0));
        assert_eq!(menu_cursor_step(2, len, ListKey::End), Some(len - 1));
        assert_eq!(menu_cursor_step(2, len, ListKey::Enter), None);
        assert_eq!(menu_cursor_step(2, len, ListKey::Menu), None);
    }

    #[test]
    fn repo_menu_specs_share_the_rendered_order_and_selectors() {
        let selectors: Vec<&str> = RepoMenuAction::ALL
            .into_iter()
            .map(|action| repo_menu_row_spec(action, false, false).selector)
            .collect();
        assert_eq!(
            selectors,
            [
                "flow-repo-menu-open-station",
                "flow-repo-menu-open-flows",
                "flow-repo-menu-copy-path",
                "flow-repo-menu-archive",
                "flow-repo-menu-remove",
            ]
        );
        assert_eq!(
            repo_menu_row_spec(RepoMenuAction::Archive, true, false).label,
            "Restore"
        );
        assert_eq!(
            repo_menu_row_spec(RepoMenuAction::Archive, false, false).label,
            "Archive"
        );
        assert_eq!(
            repo_menu_row_spec(RepoMenuAction::Remove, false, true).label,
            "Remove from repositories?"
        );
    }
}
