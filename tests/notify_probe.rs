//! Flow's desktop notifications go through the family gate, and the gate is
//! actually fed.
//!
//! Two things have to hold, and neither is visible in a rendered frame:
//!
//! 1. **One implementation.** Flow used to call `notify-rust` directly, and Warp
//!    Station had its own `notify-send`/WinRT pair. They disagreed on the part
//!    that matters to a person — Station suppressed a bubble while its window
//!    was on screen and collapsed a burst of identical texts; Flow did neither,
//!    so a run finishing under the cursor still raised a bubble over it.
//! 2. **The gate is fed.** A shared gate that always receives `None` would read
//!    as "focused" forever and every notice would be suppressed; one that
//!    always receives `Some(false)` would never suppress anything. The poll
//!    has to run before the announcement that reads it.
//!
//! This is a source scan, the same shape as `family_shapes_probe`: gpui headless
//! tests cannot take real window focus, so "is the focus polled on the same
//! beat as the scan" is intent, not a bound.

/// The notification module, as it ships.
const NOTIFY: &str = include_str!("../src/notify.rs");
/// The window's state and scan loop.
const WINDOW: &str = include_str!("../src/ui/window.rs");

fn code_lines(source: &str) -> impl Iterator<Item = &str> {
    source.lines().filter(|line| {
        let t = line.trim_start();
        // a doc comment may name the old crate it replaced; a call may not
        !t.starts_with("//")
    })
}

#[test]
fn the_desktop_channel_is_the_family_gate() {
    for line in code_lines(NOTIFY) {
        assert!(
            !line.contains("notify_rust") && !line.contains("notify-rust"),
            "notify.rs still calls the platform crate directly: {line}\n\
             The family gate in `warpui_kit_platform::desktop_notify` owns the \
             platform branch, the focus gate and the dedup; a second caller \
             drifts from it silently."
        );
        assert!(
            !line.contains("std::process::Command"),
            "notify.rs spawns a notifier itself: {line}"
        );
    }
    assert!(
        NOTIFY.contains("family::wants_desktop"),
        "notify.rs does not route through the family gate"
    );
    assert!(
        NOTIFY.contains("family::publish"),
        "notify.rs does not hand the notice to the family publisher"
    );
}

#[test]
fn the_window_polls_focus_before_it_announces() {
    let poll = WINDOW
        .find("self.window_focused = Some(Self::any_window_active(cx));")
        .expect("the scan polls the window's focus");
    let announce = WINDOW
        .find("self.announce(&next, cx);")
        .expect("the scan announces what moved");

    assert!(
        poll < announce,
        "the focus poll must run before the announcement it feeds: a run that \
         finished while the person was looking at the window would otherwise \
         raise a bubble over it, using the previous scan's answer"
    );

    // The state has to reach the gate, not just the struct.
    assert!(
        WINDOW.contains("self.window_focused,"),
        "the polled focus never reaches `notify::desktop`"
    );
    assert!(
        WINDOW.contains("&mut self.notice_dedup"),
        "the dedup memory never reaches `notify::desktop`, so a burst is a wall \
         of bubbles"
    );
}

#[test]
fn a_fresh_window_reads_as_focused_so_a_launch_is_quiet() {
    // `None` before the first poll, and the gate treats `None` as focused. A
    // window that started `Some(false)` would announce the whole board on
    // launch.
    assert!(
        WINDOW.contains("window_focused: None,"),
        "a fresh window must start un-polled (`None`), not `Some(false)`"
    );
}

#[test]
fn in_app_notices_are_alert_regions_and_never_expire_on_a_timer() {
    assert!(
        WINDOW.contains(".role(gpui::Role::Alert)"),
        "an in-app notice must be an alert region so assistive tech announces it"
    );
    assert!(
        WINDOW.contains(".tab_index(0)"),
        "the notice and its Dismiss control must be keyboard reachable"
    );
    assert!(
        WINDOW.contains("Dismiss notification"),
        "the notice keeps its named dismiss control"
    );
    assert!(
        !WINDOW.contains("from_secs(8)"),
        "a notice must not vanish after eight seconds; it stays until opened or dismissed"
    );
}
