//! The window's chrome: the title bar and the rail.
//!
//! The title bar is the family's 46: this app's mark and name, the two sibling
//! windows it can open, the one activity chip, the list toggle, the shared text
//! size and palette controls, and the window buttons. The rail is the design's
//! 76: the two work sections at the top, Settings pinned to the foot, and the
//! one pip that says how many runs wait on a person.

use gpui::prelude::*;
use gpui::{
    AnyElement, Context, FontWeight, MouseButton, SharedString, Window, WindowControlArea, div, px,
};

use gpui_kit::TestSupportExt as _;
use warpui_kit_core::A11y as _;
use warpui_kit_core::about::AppId;
use warpui_kit_core::tooltip::tooltip_text;
use warpui_kit_core::{field, icon, motion, shell};

use crate::theme;
use crate::ui::window::{FlowApp, Section};

/// The title-bar search placeholder on Runs. The field searches the board's
/// runs, their repositories and gates; the board model owns the matching.
pub(crate) const SEARCH_RUNS_PLACEHOLDER: &str = "Search runs, repos, gates…";

/// The title-bar search placeholder on Repos. There it narrows only the
/// configured repository list, by name or path.
pub(crate) const SEARCH_REPOS_PLACEHOLDER: &str = "Search repositories…";

impl FlowApp {
    /// The title bar. Everything on it is a control island in one drag region:
    /// the controls occlude the bar's press, so a click stays a click.
    pub(crate) fn render_title_bar(
        &self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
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
            .child(
                shell::title_bar_left()
                    .debug_selector(|| "flow-titlebar-left".into())
                    .child(brand())
                    .child(shell::bar_separator())
                    // the family: the sibling windows this one can open
                    .child(
                        shell::app_links()
                            .child(
                                shell::app_link(
                                    "launch-station",
                                    AppId::Station,
                                    "Open Warp Station",
                                )
                                .tooltip(tooltip_text("Open Warp Station"))
                                .on_click(cx.listener(
                                    |_, _, _, _| {
                                        if let Err(error) =
                                            warpui_kit_platform::sibling::open("warp-station")
                                        {
                                            tracing::warn!(
                                                "could not launch warp-station: {error}"
                                            );
                                        }
                                    },
                                )),
                            )
                            .child(
                                shell::app_link("launch-agent", AppId::Agent, "Open Warp Agent")
                                    .tooltip(tooltip_text("Open Warp Agent"))
                                    .on_click(cx.listener(|_, _, _, _| {
                                        if let Err(error) =
                                            warpui_kit_platform::sibling::open("warp-agent")
                                        {
                                            tracing::warn!("could not launch warp-agent: {error}");
                                        }
                                    })),
                            ),
                    )
                    // After the app links, before the search field: Back is
                    // the shell's one history control.
                    .child(self.back_button(cx)),
            );
        // The search field sits between the bar's two flexible columns, so
        // the kit's symmetric inset keeps it centred. Settings and About show
        // no field: search there is deferred.
        if let Some(search) = self.render_search_field(window) {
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
        if let Some(status) = self.render_status_group(cx) {
            right = right.child(status);
        }
        // The same phrase the OS title carries, so the two cannot disagree.
        let activity = self
            .host_snapshot
            .driving_label()
            .or_else(|| self.scanning.then(|| "Scanning".to_owned()));
        if let Some(activity) = activity {
            right = right.child(
                div()
                    .id("flow-activity")
                    .debug_selector(|| "flow-activity".into())
                    .role(gpui::Role::Status)
                    .aria_label(activity.clone())
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .h(px(24.))
                    .px(px(10.))
                    .rounded_full()
                    .bg(theme::raised())
                    .text_size(px(theme::font_meta()))
                    .text_color(theme::text_dim())
                    .child(motion::spinner(
                        "flow-activity-spinner",
                        "icons/icon-spinner.svg",
                        px(theme::icon_tiny()),
                        theme::accent_ink(),
                    ))
                    .child(activity),
            );
        }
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

    /// Whether this section has an active title-bar search. Settings and About
    /// defer search entirely: no field, no Ctrl-K focus and no query surface.
    pub(crate) fn search_active(&self) -> bool {
        matches!(self.section, Section::Runs | Section::Repos)
    }

    /// The placeholder (and accessible name) the field carries on this
    /// section. Settings is never active, so it falls back to the Runs words.
    pub(crate) fn search_placeholder(&self) -> &'static str {
        match self.section {
            Section::Repos => SEARCH_REPOS_PLACEHOLDER,
            Section::Runs | Section::Settings => SEARCH_RUNS_PLACEHOLDER,
        }
    }

    /// The title-bar search field: the kit's title-height box, its magnifier
    /// and the `Ctrl K` chip around the window's one search input. The box's
    /// id is its debug selector (`flow-search`) and the kit input carries the
    /// section's accessible name. `None` on Settings/About.
    fn render_search_field(&self, window: &Window) -> Option<AnyElement> {
        if !self.search_active() {
            return None;
        }
        let field = field::boxed(
            "flow-search",
            &self.search_focus,
            window,
            field::title_height(),
        )
        .debug_selector(|| "flow-search".into())
        .occlude()
        .flex_shrink_0()
        .w(px(theme::scaled(360.)))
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
        )
        .child(field::kbd("Ctrl K"));
        Some(field.into_any_element())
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
            .on_click(cx.listener(|this, _, window, cx| this.toggle_list(window, cx)))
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
            .child(icon(
                "icons/icon-arrow-left.svg",
                px(theme::icon_medium()),
                theme::text_muted(),
            ));
        if enabled {
            button = button
                .cursor_pointer()
                .hover(|style| style.bg(theme::raised()))
                .on_click(cx.listener(|this, _, window, cx| this.go_back(window, cx)));
        } else {
            button = button.opacity(0.45);
        }
        button.into_any_element()
    }

    /// The rail: the two work sections, then Settings at the foot. The About
    /// page is Settings' last group, so the rail never grows a fourth item.
    pub(crate) fn render_rail(&self, cx: &mut Context<Self>) -> AnyElement {
        let waiting = self.snapshot.need_you_count(None);
        let mut rail = shell::rail().debug_selector(|| "flow-rail".into());
        for section in Section::WORK {
            rail = rail.child(self.rail_item(section, waiting, cx));
        }
        rail.child(div().flex_1())
            .child(self.rail_item(Section::Settings, 0, cx))
            .into_any_element()
    }

    /// One rail item, with the pip that counts the runs waiting on a person.
    fn rail_item(&self, section: Section, waiting: usize, cx: &mut Context<Self>) -> AnyElement {
        let selector = format!("flow-rail-{}", section.key());
        let mut item = shell::rail_item(
            SharedString::from(selector.clone()),
            section.icon(),
            section.label(),
            self.section == section,
        )
        .debug_selector(move || selector.clone())
        // The kit's item carries the role and the name a screen reader hears
        // (`a11y_tab`); the suite's observation API reads the same native
        // properties, so registering the item is what lets a probe find a
        // section by its accessible name instead of by its debug selector —
        // the way `tests/screens_probe.rs` finds the rail's foot item. Inert
        // outside test builds, where it returns the element untouched.
        .test_support()
        .on_click(cx.listener(move |this, _, window, cx| {
            this.open_section(section, window, cx);
        }));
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
                    .bg(theme::CHANGES)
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
        .occlude()
        .flex_shrink_0()
        .w(px(34.))
        .h(px(32.))
        .flex()
        .items_center()
        .justify_center()
        .rounded(px(6.))
        .hover(|style| style.bg(theme::raised()))
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .tooltip(tooltip_text(label))
        .child(icon(
            icon_path,
            px(theme::icon_medium()),
            theme::text_muted(),
        ))
}
