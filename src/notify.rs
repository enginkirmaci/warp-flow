//! When a run is worth a person's attention, and how the desktop is told.
//!
//! The window draws its own card for an event it announces; the OS
//! notification is the second channel, for a person who is in another window.
//! This module owns what an event is, and delegates the platform branch and the
//! routing gate (focus, categories, dedup) to
//! [`warpui_kit_platform::desktop_notify`] — the same code Warp Station uses, so
//! the two apps cannot drift on "is this worth interrupting someone".
//!
//! A notice is about a **change** in what a run asks of a person, not about a
//! scan: `ui::window` keeps the previous state and only asks here when the
//! state moved. The first scan after launch seeds that memory instead of
//! announcing every run the window already had.

use crate::store::{Notifications, RunState};
use warpui_kit_platform::desktop_notify as family;

/// Why a run is worth a person's attention.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum NoticeKind {
    /// A run stopped on an open question.
    Waiting,
    /// A run stopped and cannot advance.
    Blocked,
    /// A run reached `done` or `merged`.
    Finished,
}

impl NoticeKind {
    /// The word the card's header and the desktop summary carry.
    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::Waiting => "Needs an answer",
            Self::Blocked => "Blocked",
            Self::Finished => "Finished",
        }
    }

    /// The family severity: a block is the one thing that cannot advance
    /// without the person, so it is the error tone; the rest are news.
    fn severity(self) -> family::Severity {
        match self {
            Self::Waiting | Self::Finished => family::Severity::Info,
            Self::Blocked => family::Severity::Error,
        }
    }

    /// The family category. A run's own transition is not something the person
    /// caused, so every kind rides the background-results switch — which is
    /// Flow's `waiting`/`blocked`/`finished` trio, collapsed into the family's
    /// one row by [`gating`].
    fn category(self) -> family::Category {
        family::Category::BackgroundResults
    }
}

/// The notice a run's state earns, if any.
///
/// A question outranks the record: the person is the one thing the run waits
/// for. A paused run is not announced even with a question open, because the
/// person is the one who stopped it. An abandoned or `wontfix` run is terminal
/// and is not an event either: the person already decided.
pub(crate) fn kind_of(status: RunState, question_open: bool) -> Option<NoticeKind> {
    if question_open && !status.is_terminal() && !status.is_paused() {
        return Some(NoticeKind::Waiting);
    }
    match status {
        RunState::Blocked => Some(NoticeKind::Blocked),
        RunState::Done | RunState::Merged => Some(NoticeKind::Finished),
        _ => None,
    }
}

/// Flow's settings as the family gate reads them.
///
/// The app's schema has three per-event switches and one `desktop` master;
/// the family gate has one row for background results. A kind is already
/// filtered by its own switch before this is built, so the family row is "on"
/// whenever the master is — the per-event choice stays in the app, where its
/// settings screen and its words live.
fn gating(preferences: &Notifications) -> family::Gating {
    family::Gating {
        enabled: preferences.desktop,
        // The window's own card is the channel that always works, so a desktop
        // bubble for the same text while Flow is on screen is duplication.
        only_when_unfocused: true,
        errors: true,
        action_confirmations: true,
        background_results: true,
    }
}

/// Tell the desktop about a notice, if the gate lets it through.
///
/// `focused` is the window's last polled state; `None` before the first poll
/// reads as focused, so a launch does not open with a wall of bubbles.
pub(crate) fn desktop(
    kind: NoticeKind,
    title: &str,
    body: &str,
    focused: Option<bool>,
    preferences: &Notifications,
    dedup: &mut family::Dedup,
) {
    let text = format!("{title} — {body}");
    let Some(notice) = family::wants_desktop(
        "Warp Flow",
        kind.category(),
        kind.severity(),
        &text,
        focused,
        gating(preferences),
        dedup,
    ) else {
        return;
    };
    // The summary names the event, so a daemon's history reads "Warp Flow ·
    // Needs an answer" rather than one undifferentiated app name.
    let notice = family::DesktopNotice {
        summary: format!("Warp Flow · {}", kind.label()),
        ..notice
    };
    // The call is one shot on both platforms and the gate already dedups, so a
    // short-lived thread keeps a WinRT notifier spin-up off the frame.
    let spawned = std::thread::Builder::new()
        .name("warp-flow-notify".to_owned())
        .spawn(move || {
            if let Err(error) = family::publish(&notice) {
                tracing::debug!("desktop notification failed: {error}");
            }
        });
    if let Err(error) = spawned {
        tracing::debug!("desktop notification thread failed: {error}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_question_outranks_the_state_but_not_a_finished_run() {
        assert_eq!(
            kind_of(RunState::Running, true),
            Some(NoticeKind::Waiting),
            "a question is the event, whatever the record says"
        );
        assert_eq!(
            kind_of(RunState::Done, true),
            Some(NoticeKind::Finished),
            "a terminal run with an open question is not waiting on anyone"
        );
        assert_eq!(
            kind_of(RunState::Paused, true),
            None,
            "the person stopped this run; it is not asking for them"
        );
        assert_eq!(kind_of(RunState::Running, false), None);
        assert_eq!(kind_of(RunState::Blocked, false), Some(NoticeKind::Blocked));
        assert_eq!(kind_of(RunState::Merged, false), Some(NoticeKind::Finished));
        assert_eq!(kind_of(RunState::Abandoned, false), None);
        assert_eq!(kind_of(RunState::Wontfix, false), None);
    }

    /// The two behaviours Flow did not have before it shared the gate: a run
    /// finishing while the window is on screen raises no bubble, and a burst of
    /// identical texts is one bubble.
    #[test]
    fn a_run_that_changes_while_flow_is_on_screen_says_nothing() {
        let preferences = Notifications {
            desktop: true,
            ..Notifications::default()
        };
        let mut dedup = family::Dedup::default();
        assert!(
            family::wants_desktop(
                "Warp Flow",
                NoticeKind::Finished.category(),
                NoticeKind::Finished.severity(),
                "alpha — The run finished.",
                Some(true),
                gating(&preferences),
                &mut dedup,
            )
            .is_none(),
            "the window's own card is right there"
        );
        assert!(
            family::wants_desktop(
                "Warp Flow",
                NoticeKind::Finished.category(),
                NoticeKind::Finished.severity(),
                "alpha — The run finished.",
                Some(false),
                gating(&preferences),
                &mut dedup,
            )
            .is_some(),
            "away from the window, the desktop is the only channel"
        );
    }

    #[test]
    fn the_desktop_switch_is_the_master() {
        let off = Notifications {
            desktop: false,
            ..Notifications::default()
        };
        let mut dedup = family::Dedup::default();
        assert!(
            family::wants_desktop(
                "Warp Flow",
                NoticeKind::Blocked.category(),
                NoticeKind::Blocked.severity(),
                "alpha — blocked",
                Some(false),
                gating(&off),
                &mut dedup,
            )
            .is_none()
        );
    }
}
