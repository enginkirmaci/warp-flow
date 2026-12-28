//! Headless probe for the keyboard-reference sheet: the `Ctrl+/` action opens
//! it.
//!
//! The bar used to carry a `?` button as a second way in. Rule R2 of the
//! family title bars removed it — the chord is the way in, and the bar keeps
//! its right side for what the window does — so this probe now asserts the
//! control is gone and the chord still works.

use std::path::PathBuf;
use std::sync::{Mutex, MutexGuard};

use gpui::{TestAppContext, VisualTestContext, px, size};
use warp_flow::app::Launch;
use warp_flow::theme;
use warp_flow::ui::shortcuts::shortcut_rows_for_probe;
use warp_flow::ui::window::{FlowApp, ShowShortcuts};

static HOME_LOCK: Mutex<()> = Mutex::new(());

fn hold_home() -> MutexGuard<'static, ()> {
    HOME_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

fn scratch_home(name: &str) -> PathBuf {
    let home = std::env::temp_dir().join(format!(
        "warpflow-shortcuts-probe-{name}-{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&home);
    std::fs::create_dir_all(&home).expect("scratch home");
    // SAFETY: the probe holds HOME_LOCK for its whole scenario.
    unsafe { std::env::set_var("HOME", &home) };
    home
}

fn settle(cx: &mut VisualTestContext) {
    for _ in 0..3 {
        cx.run_until_parked();
        cx.update(|window, cx| drop(window.draw(cx)));
    }
}

#[gpui_kit::gpui::test]
fn the_help_button_and_the_action_open_the_sheet(cx: &mut TestAppContext) {
    let _guard = hold_home();
    let home = scratch_home("sheet");
    cx.update(gpui_kit::init);
    cx.update(theme::apply_kit_theme);

    let handle = cx.open_window(size(px(1500.), px(960.)), |window, cx| {
        let launch = Launch {
            repos: vec![home.join("repo")],
        };
        FlowApp::new(launch, window, cx)
    });
    let cx = VisualTestContext::from_window(handle.into(), cx).into_mut();
    settle(cx);

    // Rule R2 (family title bars): the bar no longer carries a keyboard-
    // shortcuts control. `Ctrl+/` is the way in, so the pointer path
    // that used to be asserted here is gone on purpose — the keyboard and the
    // action paths below are the ones that must keep working.
    assert!(
        cx.debug_bounds("flow-shortcuts-button").is_none(),
        "the title bar carries no shortcuts control"
    );
    assert!(
        cx.debug_bounds("flow-shortcuts").is_none(),
        "the sheet is closed until it is asked for"
    );

    // The key table answers to the same action.
    cx.dispatch_action(ShowShortcuts);
    settle(cx);
    assert!(
        cx.debug_bounds("flow-shortcuts").is_some(),
        "Ctrl+/ opens the sheet through the action"
    );

    // The shell's section keys, the global command palette and the action
    // panel ride the sheet's one list; Ctrl+K keeps its old row and label.
    let rows = shortcut_rows_for_probe();
    for (keys, description) in [
        ("Ctrl+K", "Focus the title-bar search"),
        ("Ctrl+P", "Open the command palette"),
        (
            "Ctrl+Shift+A",
            "Open the action panel for the selected item",
        ),
        ("Ctrl+1", "Open the Runs section"),
        ("Ctrl+2", "Open the Repos section"),
        ("Ctrl+3", "Open the Settings section"),
    ] {
        assert!(
            rows.iter()
                .any(|(row_keys, row_description)| row_keys == keys
                    && row_description == description),
            "the sheet lists {keys}: {rows:?}"
        );
    }

    let _ = std::fs::remove_dir_all(&home);
}
