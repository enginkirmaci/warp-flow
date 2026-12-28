//! The window's chrome: the title bar and the rail.
//!
//! The title bar is the family's 46: this app's mark and name, the family row,
//! the section's search or the lane-status group, the list toggle and the
//! window buttons. The rail is the design's 76: the two work sections at the
//! top, Settings pinned to the foot, and the one pip that says how many runs
//! wait on a person. No chip restates what is driving: an open run says that in
//! its own head, and the OS title still carries the phrase for a window the
//! person has left.

use gpui::prelude::*;
use gpui::{
    AnyElement, Context, FontWeight, MouseButton, SharedString, Window, WindowControlArea, div, px,
};

use gpui_kit::TestSupportExt as _;
use gpui_kit::base::A11yDisabledExt as _;
use warpui_kit_core::A11y as _;
use warpui_kit_core::about::AppId;
use warpui_kit_core::tooltip::tooltip_text;
use warpui_kit_core::{field, icon, shell};

use crate::theme;
use crate::ui::new_run;
use crate::ui::window::{FlowApp, Section};

/// The title-bar search placeholder on Runs. It names what the board model
/// actually matches — a run's title, id, repository, lane word, step and task —
/// and claims nothing the query cannot reach.
pub(crate) const SEARCH_RUNS_PLACEHOLDER: &str = "Search runs, repos, steps…";

/// The title-bar search placeholder on Repos. There it narrows only the
/// configured repository list, by name or path.
pub(crate) const SEARCH_REPOS_PLACEHOLDER: &str = "Search repositories…";

/// The title-bar search placeholder on Settings. The one filter spans the
/// section's five groups, the selected group's rows and, on About, the
/// installed family.
pub(crate) const SEARCH_SETTINGS_PLACEHOLDER: &str = "Search settings…";

/// Below this window width the title bar drops the family row, folds the
/// search box to an icon (or a compact field while it is in use) and lets the
/// status group shrink to its attention entry, so the controls a person needs
/// at 940 px — New run, Refresh, the list toggle and the window buttons — keep
/// their room instead of overlapping the search field.
fn title_bar_narrow(window: &Window) -> bool {
    f32::from(window.bounds().size.width) < theme::AUTO_FOLD_WIDTH
}

impl FlowApp {
    /// The title bar. Everything on it is a control island in one drag region:
    /// the controls occlude the bar's press, so a click stays a click.
    pub(crate) fn render_title_bar(
        &self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let narrow = title_bar_narrow(window);
        let mut bar = shell::title_bar()
            .debug_selector(|| "flow-titlebar".into())
            // Windows turns this hitbox into HTCAPTION; the controls on the bar
            // occlude and stop the press, so they stay clickable. Linux starts
            // the move on the first motion, so a plain click never drags.
            .window_control_area(WindowControlArea::Drag)
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| {
                    gpui_kit::base::GlobalState::suppress_text_selection(cx);
                    this.titlebar_should_move = true;
                }),
            )
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, _, _, _| this.titlebar_should_move = false),
            )
            .on_mouse_move(
                cx.listener(|this, event: &gpui::MouseMoveEvent, window, _| {
                    if this.titlebar_should_move {
                        this.titlebar_should_move = false;
                        if event.pressed_button == Some(MouseButton::Left) {
                            window.start_window_move();
                        }
                    }
                }),
            )
            .on_mouse_down_out(cx.listener(|this, _, _, _| this.titlebar_should_move = false))
            // the left column carries the bar's inset and the brand, so the
            // right side can run flush to the window edge — see the kit's
            // `title_bar` for why that split is not cosmetic
            .child({
                let mut left = shell::title_bar_left()
                    .debug_selector(|| "flow-titlebar-left".into())
                    .child(brand())
                    .child(shell::bar_separator());
                // The family row is the first thing a narrow bar drops: the
                // suite links are convenience, while Back and the section's
                // own controls are the work. It returns as soon as the
                // window is wide enough.
                if !narrow {
                    left = left.child(shell::family_links(AppId::Flow, true));
                }
                // After the app links, before the search field: Back is the
                // shell's one history control.
                left.child(self.back_button(cx))
            });
        // The search field sits between the bar's two flexible columns, so
        // the kit's symmetric inset keeps it centred. Settings and About show
        // no field: search there is deferred.
        if let Some(search) = self.render_search_field(window, cx) {
            bar = bar.child(search);
        }
        let mut right = div()
            .debug_selector(|| "flow-titlebar-right".into())
            .flex_1()
            .min_w_0()
            .flex()
            .items_center()
            .justify_end()
            .gap_2();
        // The global lane-status group sits after the search area and before
        // the right-hand controls.
        if let Some(status) = self.render_status_group(narrow, cx) {
            right = right.child(status);
        }
        // At a narrow width the Runs list auto-folds away (unless the person
        // brings it back with the toggle or Ctrl+\). New run and Refresh live
        // in that list's head, so the title bar keeps them reachable while the
        // list is not drawn: the primary action never depends on the folded
        // pane. Once the list is drawn they live there and this pair steps
        // aside so no control is said twice.
        if self.section == Section::Runs
            && self.list_effectively_hidden(window)
            && !self.settings.repos.is_empty()
        {
            right = right
                .child(
                    title_icon(
                        "flow-runs-refresh",
                        "Refresh the runs",
                        "icons/icon-refresh.svg",
                    )
                    .on_click(cx.listener(|this, _, _, cx| this.refresh_now(cx)))
                    .on_key_down(cx.listener(
                        |this, event: &gpui::KeyDownEvent, _, cx| {
                            if matches!(event.keystroke.key.as_str(), "enter" | "space" | " ") {
                                this.refresh_now(cx);
                                cx.stop_propagation();
                            }
                        },
                    )),
                )
                .child(new_run::button(self, cx));
        }
        // The window says what it is driving in its OS title only: the bar
        // keeps its right side for the controls a person presses, and a
        // phrase that restates the open run's own state is one more thing to
        // read on a row already full of them.
        // The keyboard-shortcuts control is not on the bar: `Ctrl+/` opens
        // the sheet, and the bar keeps its right side for what the window
        // does. The text size and palette live in Settings for the same reason.
        right = right
            .child(self.list_toggle(window, cx))
            .child(shell::bar_separator())
            .child(
                shell::window_cluster()
                    .when(shell::minimize_control_visible(), |row| {
                        row.child(shell::window_button(
                            "minimize-window",
                            "Minimize",
                            true,
                            icon(
                                "icons/icon-window-minimize.svg",
                                px(theme::icon_medium()),
                                theme::text_muted(),
                            )
                            .into_any_element(),
                            |_, window, _| window.minimize_window(),
                        ))
                    })
                    .when(self.zoom_available, |row| {
                        row.child(shell::window_button(
                            "zoom",
                            shell::zoom_label(self.maximized),
                            true,
                            shell::zoom_glyph(self.maximized, theme::text_muted()),
                            cx.listener(|_, _, window, cx| {
                                window.zoom_window();
                                // the compositor toggles asynchronously —
                                // nudge a repaint so the maximize/restore
                                // glyph keeps up
                                cx.notify();
                            }),
                        ))
                    })
                    .child(shell::window_close_button(
                        "close-window",
                        true,
                        icon(
                            "icons/icon-window-close.svg",
                            px(theme::icon_medium()),
                            theme::text_muted(),
                        )
                        .into_any_element(),
                        |_, window, _| window.remove_window(),
                    )),
            );
        bar.child(right).into_any_element()
    }

    /// Whether this section has an active title-bar search. Every section does:
    /// the query is one filter for the section on screen (Runs' board, Repos'
    /// list, Settings' five groups and their rows, About's installed family).
    pub(crate) fn search_active(&self) -> bool {
        matches!(
            self.section,
            Section::Runs | Section::Repos | Section::Settings
        )
    }

    /// The placeholder (and accessible name) the field carries on this
    /// section, naming only what that section's query matches.
    pub(crate) fn search_placeholder(&self) -> &'static str {
        match self.section {
            Section::Repos => SEARCH_REPOS_PLACEHOLDER,
            Section::Runs => SEARCH_RUNS_PLACEHOLDER,
            Section::Settings => SEARCH_SETTINGS_PLACEHOLDER,
        }
    }

    /// The title-bar search field: the kit's title-height box, its magnifier
    /// and the `Ctrl K` chip around the window's one search input. The box's
    /// id is its debug selector (`flow-search`) and the kit input carries the
    /// section's accessible name.
    fn render_search_field(&self, window: &Window, cx: &mut Context<Self>) -> Option<AnyElement> {
        if !self.search_active() {
            return None;
        }
        let narrow = title_bar_narrow(window);
        // A narrow bar keeps the search one click (and Ctrl+K) away as a
        // magnifier; focusing it or typing a query brings the compact field
        // back so the query stays visible while it filters.
        if narrow && !self.search_focus.is_focused(window) && self.query.is_empty() {
            return Some(
                title_icon(
                    "flow-search-toggle",
                    "Search (Ctrl+K)",
                    "icons/icon-search.svg",
                )
                .on_click(cx.listener(|this, _, window, cx| this.focus_search(window, cx)))
                .on_key_down(cx.listener(|this, event: &gpui::KeyDownEvent, window, cx| {
                    if matches!(event.keystroke.key.as_str(), "enter" | "space" | " ") {
                        this.focus_search(window, cx);
                        cx.stop_propagation();
                    }
                }))
                .into_any_element(),
            );
        }
        let mut search_box = field::boxed(
            "flow-search",
            &self.search_focus,
            window,
            field::title_height(),
        )
        .debug_selector(|| "flow-search".into())
        .occlude()
        .flex_shrink_0()
        .w(px(theme::scaled(if narrow { 190. } else { 360. })))
        // The bar starts a window move on its own press; the field is a
        // control and must keep its press.
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .child(icon(
            "icons/icon-search.svg",
            px(theme::icon_small()),
            theme::text_muted(),
        ))
        .child(
            field::input(&self.search_field)
                .cleanable(true)
                .aria_label(self.search_placeholder()),
        );
        if !narrow {
            search_box = search_box.child(field::kbd("Ctrl K"));
        }
        Some(search_box.into_any_element())
    }

    /// The list toggle: the pane the shell folds away, and the one `Ctrl+\`
    /// presses.
    fn list_toggle(&self, window: &Window, cx: &mut Context<Self>) -> AnyElement {
        // The label names the shortcut: the title bar is where a person looks
        // for a pane's toggle, and `Ctrl+\` is otherwise only in their head
        // once they have read the docs. The glyph and name follow the list's
        // effective visibility, so the Runs auto-fold below 1180 px says Show
        // even while the stored preference is visible.
        let (icon_path, label) = if self.list_effectively_hidden(window) {
            ("icons/icon-panel-left-off.svg", "Show the list (Ctrl+\\)")
        } else {
            ("icons/icon-panel-left-on.svg", "Hide the list (Ctrl+\\)")
        };
        title_icon("flow-list-toggle", label, icon_path)
            .debug_selector(|| "flow-list-toggle".into())
            .test_support()
            .track_focus(&self.list_toggle_focus)
            .on_click(cx.listener(|this, _, window, cx| this.toggle_list(window, cx)))
            .on_key_down(cx.listener(|this, event: &gpui::KeyDownEvent, window, cx| {
                if matches!(event.keystroke.key.as_str(), "enter" | "space" | " ") {
                    this.toggle_list(window, cx);
                    cx.stop_propagation();
                }
            }))
            .into_any_element()
    }

    /// The Back control: one pop of the history stack, disabled exactly when
    /// the stack is empty. `Alt+←` runs the same pop.
    fn back_button(&self, cx: &mut Context<Self>) -> AnyElement {
        let enabled = !self.history.is_empty();
        let mut button = div()
            .id("flow-back")
            .debug_selector(|| "flow-back".into())
            .a11y_button("Back")
            .aria_keyshortcuts("Alt+←")
            .track_focus(&self.back_focus)
            .tab_index(0)
            .test_support()
            .occlude()
            .flex_shrink_0()
            .w(px(34.))
            .h(px(32.))
            .flex()
            .items_center()
            .justify_center()
            .rounded(px(6.))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .tooltip(tooltip_text("Back (Alt+←)"))
            .focus_visible(|style| style.bg(theme::raised()))
            .when(!enabled, |button| {
                button.aria_description("Nothing to go back to")
            })
            .child(icon(
                "icons/icon-arrow-left.svg",
                px(theme::icon_medium()),
                theme::text_muted(),
            ));
        if enabled {
            button = button
                .cursor_pointer()
                .hover(|style| style.bg(theme::raised()))
                .on_click(cx.listener(|this, _, window, cx| this.go_back(window, cx)))
                .on_key_down(cx.listener(|this, event: &gpui::KeyDownEvent, window, cx| {
                    if matches!(event.keystroke.key.as_str(), "enter" | "space" | " ") {
                        this.go_back(window, cx);
                        cx.stop_propagation();
                    }
                }));
        } else {
            button = button.opacity(0.45);
        }
        button.a11y_disabled(!enabled).into_any_element()
    }

    /// The rail: the two work sections, then Settings at the foot. The About
    /// page is Settings' last group, so the rail never grows a fourth item.
    pub(crate) fn render_rail(&self, cx: &mut Context<Self>) -> AnyElement {
        let waiting = self.rail_pip_number();
        let mut rail = shell::rail().debug_selector(|| "flow-rail".into());
        for section in Section::WORK {
            rail = rail.child(self.rail_item(section, waiting, cx));
        }
        rail.child(div().flex_1())
            .child(self.rail_item(Section::Settings, 0, cx))
            .into_any_element()
    }

    /// The number the rail pip shows: the one attention reading, of the
    /// active repositories, exactly as the status group and the OS title read
    /// it — not every scanned run, which would count an archived
    /// repository's. Both the pip and its probe go through here, so what is
    /// drawn and what is asserted cannot come from two places.
    pub(crate) fn rail_pip_number(&self) -> usize {
        self.active_attention_count()
    }

    /// One rail item, with the pip that counts the runs waiting on a person.
    fn rail_item(&self, section: Section, waiting: usize, cx: &mut Context<Self>) -> AnyElement {
        let selector = format!("flow-rail-{}", section.key());
        let focus = match section {
            Section::Runs => &self.runs_rail_focus,
            Section::Repos => &self.repos_rail_focus,
            Section::Settings => &self.settings_rail_focus,
        };
        let mut item = shell::rail_item(
            SharedString::from(selector.clone()),
            section.icon(),
            section.label(),
            self.section == section,
        )
        .debug_selector(move || selector.clone())
        .aria_keyshortcuts(section.shortcut())
        .track_focus(focus)
        .tab_index(0)
        .focus_visible(|style| style.bg(theme::raised()))
        // The kit's item carries the role and the name a screen reader hears
        // (`a11y_tab`); the suite's observation API reads the same native
        // properties, so registering the item is what lets a probe find a
        // section by its accessible name instead of by its debug selector —
        // the way `tests/screens_probe.rs` finds the rail's foot item. Inert
        // outside test builds, where it returns the element untouched.
        .test_support()
        .on_click(cx.listener(move |this, _, window, cx| {
            this.open_section(section, window, cx);
        }))
        .on_key_down(
            cx.listener(move |this, event: &gpui::KeyDownEvent, window, cx| {
                if matches!(event.keystroke.key.as_str(), "enter" | "space" | " ") {
                    this.open_section(section, window, cx);
                    cx.stop_propagation();
                }
            }),
        );
        if section == Section::Runs && waiting > 0 {
            item = item.child(
                div()
                    .debug_selector(|| "flow-rail-pip".into())
                    .absolute()
                    .top(px(4.))
                    .right(px(10.))
                    .min_w(px(16.))
                    .h(px(16.))
                    .px_1()
                    .rounded(px(8.))
                    // The attention hue, the one the status group's worded
                    // entry carries: the two badges count the same runs and
                    // must look like it.
                    .bg(crate::ui::status_group::ATTENTION_HUE)
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_size(px(theme::font_micro()))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(theme::on_accent())
                    .child(format!("{waiting}")),
            );
        }
        item.into_any_element()
    }
}

/// The app's mark and name: the bare accent glyph, then the kit's two-voice
/// wordmark. Both come from `AppId::Flow`, so the bar cannot name an app it is
/// not — the word is derived from the id, not typed here.
fn brand() -> AnyElement {
    div()
        .flex_shrink_0()
        .flex()
        .items_center()
        .gap(px(8.))
        .child(warpui_kit_core::about::glyph(
            AppId::Flow,
            px(theme::icon_large()),
            theme::accent_ink(),
        ))
        .child(shell::wordmark(AppId::Flow))
        .into_any_element()
}

/// A title bar icon button: a control island inside the drag region.
fn title_icon(
    id: &'static str,
    label: &'static str,
    icon_path: &'static str,
) -> gpui::Stateful<gpui::Div> {
    div()
        .id(id)
        .debug_selector(move || id.into())
        .a11y_button(label)
        .cursor_pointer()
        .tab_index(0)
        .occlude()
        .flex_shrink_0()
        .w(px(34.))
        .h(px(32.))
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(6.))
        .hover(|style| style.bg(theme::raised()))
        .focus_visible(|style| style.bg(theme::raised()))
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .tooltip(tooltip_text(label))
        .child(icon(
            icon_path,
            px(theme::icon_medium()),
            theme::text_muted(),
        ))
}
