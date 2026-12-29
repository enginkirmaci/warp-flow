//! The keyboard-reference sheet: every key this window answers to, from the
//! same map the handlers use.
//!
//! The family's chord is `Ctrl+/`; the sheet is
//! [`warpui_kit_core::shortcuts::dialog`], and the card takes the focus while
//! it is up so a list cannot move its cursor underneath it.

use gpui::prelude::*;
use gpui::{AnyElement, Context, KeyDownEvent, SharedString, Window, div};
use warpui_kit_core::shortcuts::{self, Group};

use crate::ui::window::FlowApp;

impl FlowApp {
    /// Show or close the sheet, moving the keyboard with it.
    pub(crate) fn toggle_shortcuts(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.new_run.is_some() {
            // the New run form is a blocking surface; the sheet does not open
            // over another blocking one
            return;
        }
        self.shortcuts_open = !self.shortcuts_open;
        if self.shortcuts_open {
            self.shortcuts_return_focus = window.focused(cx);
            window.focus(&self.shortcuts_focus, cx);
        } else {
            self.restore_shortcuts_focus(window, cx);
        }
        cx.notify();
    }

    fn close_shortcuts(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.shortcuts_open {
            self.shortcuts_open = false;
            self.restore_shortcuts_focus(window, cx);
            cx.notify();
        }
    }

    fn restore_shortcuts_focus(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(focus) = self.shortcuts_return_focus.take() {
            window.focus(&focus, cx);
        } else {
            self.focus_screen(window, cx);
        }
    }

    /// The sheet, when it is open. `Escape` is the caller's close path in the
    /// kit's API; the wrapper catches it as it bubbles from the card.
    pub(crate) fn render_shortcuts(&self, cx: &mut Context<Self>) -> AnyElement {
        let groups = shortcut_groups();
        let on_close = cx.listener(|this, _, window, cx| this.close_shortcuts(window, cx));
        div()
            .id("flow-shortcuts")
            .debug_selector(|| "flow-shortcuts".into())
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                if event.keystroke.key == "escape" {
                    this.close_shortcuts(window, cx);
                    cx.stop_propagation();
                }
            }))
            .child(shortcuts::dialog(
                "flow-shortcut-sheet",
                "Keyboard shortcuts",
                &groups,
                &self.shortcuts_focus,
                on_close,
            ))
            .into_any_element()
    }
}

/// Every row the keyboard-reference sheet lists, in the sheet's group order.
fn shortcut_groups() -> Vec<Group> {
    vec![
        Group::new(
            "Window",
            vec![
                (
                    SharedString::from("Alt+←"),
                    SharedString::from("Go back to the previous view"),
                ),
                (
                    SharedString::from("Ctrl+K"),
                    SharedString::from("Focus the title-bar search"),
                ),
                (
                    SharedString::from("Ctrl+P"),
                    SharedString::from("Open the command palette"),
                ),
                (
                    SharedString::from("Ctrl+Shift+A"),
                    SharedString::from("Open the action panel for the selected item"),
                ),
                (
                    SharedString::from("Ctrl+1"),
                    SharedString::from("Open the Runs section"),
                ),
                (
                    SharedString::from("Ctrl+2"),
                    SharedString::from("Open the Repos section"),
                ),
                (
                    SharedString::from("Ctrl+3"),
                    SharedString::from("Open the Settings section"),
                ),
                (
                    SharedString::from("Ctrl+\\"),
                    SharedString::from("Fold the list pane away, or bring it back"),
                ),
                (
                    SharedString::from("Ctrl+/"),
                    SharedString::from("Show this sheet"),
                ),
            ],
        ),
        Group::new(
            "Panes and lists",
            vec![
                (
                    SharedString::from("← / →"),
                    SharedString::from("Move between the list and the detail"),
                ),
                (
                    SharedString::from("Tab / Shift+Tab"),
                    SharedString::from("The same move, for the tab habit"),
                ),
                (
                    SharedString::from("↑ / ↓"),
                    SharedString::from("Move the focused list's cursor"),
                ),
                (
                    SharedString::from("Home / End"),
                    SharedString::from("First or last row"),
                ),
                (
                    SharedString::from("PgUp / PgDn"),
                    SharedString::from("Move a page at a time"),
                ),
                (
                    SharedString::from("Enter"),
                    SharedString::from("Open the cursor's run"),
                ),
                (
                    SharedString::from("C"),
                    SharedString::from("Copy the cursor's run id"),
                ),
            ],
        ),
        Group::new(
            "Run",
            vec![(
                SharedString::from("Esc"),
                SharedString::from("Close the run and go back to the list"),
            )],
        ),
        Group::new(
            "Flow editor",
            vec![(
                SharedString::from("Ctrl+S"),
                SharedString::from("Save the flow editor's unsaved changes"),
            )],
        ),
    ]
}

/// Every `(keys, description)` row the sheet lists. The probe reads this same
/// list the sheet draws, so a new binding cannot be listed in one and missing
/// from the other.
#[doc(hidden)]
pub fn shortcut_rows_for_probe() -> Vec<(String, String)> {
    shortcut_groups()
        .into_iter()
        .flat_map(|group| group.rows)
        .map(|(keys, description)| (keys.to_string(), description.to_string()))
        .collect()
}
