//! The warp-flow theme: the family palette, type and scale from
//! `warpui-kit-core`, re-exported under the app's `theme::` paths, plus the
//! kit mapping and this screen's layout constants.

use warpui_kit_core::palette;
// every shared font step and color const stays reachable as `theme::X`
pub use warpui_kit_core::fonts::*;
pub use warpui_kit_core::shell::scaled;

// The live palette readers, re-exported as the app's own vocabulary.
pub use warpui_kit_core::palette::{
    ADD, DANGER, HOVER, ON_DANGER, SCRIM, WARN, accent, accent_hover, accent_ink, accent_soft,
    border_light, hairline, line_strong, on_accent, panel, popup, raised, surface, text, text_dim,
    text_muted, tint, well, window_chrome,
};

// ---- entity hues ------------------------------------------------------------
//
// The design's one-hue-per-meaning table, read from the live palette. Flow
// reads them as run states: running work is `BEHIND` with a spinner, a run that
// waits on a person and a failed gate take `CHANGES`, blocked takes `DANGER`,
// landed takes `OK`, and triage/ready/paused stay quiet in `text_muted` and
// `text_dim` because they are not wrong, they only wait.
pub use warpui_kit_core::palette::{AHEAD, BEHIND, BRANCH, CHANGES, ISSUE, PR};

/// The design's `ok`: clean, landed, added lines. The palette's success hue.
pub const OK: gpui::Rgba = palette::ADD;

/// The design's `changes` wash for a picked option and a waiting card's border.
pub fn changes_bg() -> gpui::Hsla {
    tint(CHANGES)
}

/// The design's `danger` wash for a blocked card and an armed destructive
/// control.
pub fn danger_bg() -> gpui::Hsla {
    tint(DANGER)
}

/// The design's `behind` wash for a running pill.
pub fn running_bg() -> gpui::Hsla {
    tint(BEHIND)
}

/// The design's `ok` wash for a landed pill.
pub fn ok_bg() -> gpui::Hsla {
    tint(OK)
}

/// Blend an opaque overlay into a base at `alpha` (0..=1). Used by the Run
/// workspace's tinted bands, which need one opaque colour rather than a
/// translucent fill over an unknown parent.
pub fn mix(base: gpui::Rgba, overlay: gpui::Rgba, alpha: f32) -> gpui::Rgba {
    let alpha = alpha.clamp(0., 1.);
    gpui::Rgba {
        r: base.r + (overlay.r - base.r) * alpha,
        g: base.g + (overlay.g - base.g) * alpha,
        b: base.b + (overlay.b - base.b) * alpha,
        a: 1.,
    }
}

/// The waiting-question band: the rail's dark tone with the smallest warm
/// changes cast, close to the E2 question surface without leaving the live
/// palette.
pub fn run_question_bg() -> gpui::Rgba {
    mix(window_chrome(), CHANGES, 0.03)
}

// ---- shell metrics ----------------------------------------------------------

/// The title bar's height, from the shared shell.
pub const TITLEBAR_H: f32 = warpui_kit_core::shell::TITLE_BAR_HEIGHT;

/// The list pane's width when nothing has been dragged, outside Runs: 432,
/// the design's.
pub const LIST_WIDTH: f32 = warpui_kit_core::shell::LIST_WIDTH;

/// The Runs list's width when nothing has been dragged: 360, so the board
/// shows Triage through Waiting on you at a 1500 px window. A saved drag
/// overrides it.
pub const RUNS_LIST_WIDTH: f32 = 360.;

/// Below this window width the Runs list folds away on its own. The saved
/// width and the toggle preference are kept and return when the window widens.
pub const AUTO_FOLD_WIDTH: f32 = warpui_kit_core::shell::COMPACT_WINDOW_WIDTH;

/// A repository row in the list, and a run row in the runs list.
pub const ROW_HEIGHT: f32 = 64.;

/// One lane band over the runs that share a state.
pub const LANE_HEIGHT: f32 = 32.;

/// One attempt row in the history.
pub const ATTEMPT_HEIGHT: f32 = 44.;

/// One gate row in the gates editor.
pub const GATE_ROW_HEIGHT: f32 = 38.;

/// The Changes desk's file rail: 320, narrowing to 220 under 1500.
pub const CHANGES_RAIL_WIDTH: f32 = 320.;
pub const CHANGES_RAIL_NARROW: f32 = 220.;
/// Below this window width the changes rail drops the folder suffix.
pub const NARROW_WINDOW_WIDTH: f32 = 1500.;

/// The Documents reader's file rail.
pub const ARTIFACTS_RAIL_WIDTH: f32 = 240.;

/// The task chip's height and the state pill's.
pub const CHIP_HEIGHT: f32 = 22.;
pub const PILL_HEIGHT: f32 = 22.;

/// The mark a selected row carries down its left edge (a tab's is the shell's).
pub const ROW_MARK: f32 = 3.;

/// The gap between the run screen's sections.
pub const RUN_GAP: f32 = 16.;

// ---- gpui-kit theme mapping ------------------------------------------------

/// Map the family palette onto gpui-kit's theme tokens. Called by
/// `bootstrap::init` before the first frame, and again after a palette or
/// desktop-scale change.
pub fn apply_kit_theme(cx: &mut gpui::App) {
    let ramp = palette::current_ramp();
    // The accent follows the live palette: one switch moves surfaces and accent.
    warpui_kit_core::apply_kit_theme(
        ramp.accent_colors(),
        &warpui_kit_core::fonts::active_tokens(),
        ramp.base,
        cx,
    );
}

#[cfg(test)]
mod tests {
    use gpui::Rgba;

    use super::palette::{self, RAMPS};

    /// WCAG's relative luminance for one sRGB channel in 0..=1.
    fn linear(channel: f32) -> f64 {
        let channel = f64::from(channel);
        if channel <= 0.04045 {
            channel / 12.92
        } else {
            ((channel + 0.055) / 1.055).powf(2.4)
        }
    }

    fn luminance(color: Rgba) -> f64 {
        0.2126 * linear(color.r) + 0.7152 * linear(color.g) + 0.0722 * linear(color.b)
    }

    fn contrast(left: Rgba, right: Rgba) -> f64 {
        let left = luminance(left);
        let right = luminance(right);
        let (high, low) = if left >= right {
            (left, right)
        } else {
            (right, left)
        };
        (high + 0.05) / (low + 0.05)
    }

    /// The plan card and Run screen text pairs clear WCAG AA for normal text
    /// in every palette the settings offer, and the focus indicator clears the
    /// 3:1 non-text threshold on the surfaces it is drawn over.
    #[test]
    fn plan_card_and_run_text_clear_wcag_aa_in_every_palette() {
        for ramp in &RAMPS {
            let surfaces = [
                ("well", ramp.well),
                ("chrome", ramp.chrome),
                ("base", ramp.base),
                ("panel", ramp.panel),
                ("raised", ramp.raised),
            ];
            for (fg_name, fg) in [
                ("text", ramp.text),
                ("text_dim", ramp.text_dim),
                ("text_muted", ramp.text_muted),
            ] {
                for (bg_name, bg) in surfaces {
                    let ratio = contrast(fg, bg);
                    assert!(
                        ratio >= 4.5,
                        "{}: {fg_name} on {bg_name} is {ratio:.2}:1, below AA 4.5:1",
                        ramp.key
                    );
                }
            }
            for (bg_name, bg) in [
                ("base", ramp.base),
                ("panel", ramp.panel),
                ("accent_soft", ramp.accent_soft),
                ("raised", ramp.raised),
            ] {
                let ratio = contrast(ramp.accent_ink, bg);
                assert!(
                    ratio >= 4.5,
                    "{}: accent_ink on {bg_name} is {ratio:.2}:1, below AA",
                    ramp.key
                );
            }
            for (bg_name, bg) in [("accent", ramp.accent), ("accent_hover", ramp.accent_hover)] {
                let ratio = contrast(ramp.on_accent, bg);
                assert!(
                    ratio >= 4.5,
                    "{}: on_accent on {bg_name} is {ratio:.2}:1, below AA",
                    ramp.key
                );
            }
            for (fg_name, fg) in [
                ("warning", palette::WARN),
                ("changes", palette::CHANGES),
                ("danger", palette::DANGER),
            ] {
                for (bg_name, bg) in [
                    ("base", ramp.base),
                    ("panel", ramp.panel),
                    ("raised", ramp.raised),
                ] {
                    let ratio = contrast(fg, bg);
                    assert!(
                        ratio >= 4.5,
                        "{}: {fg_name} on {bg_name} is {ratio:.2}:1, below AA",
                        ramp.key
                    );
                }
            }
            for (bg_name, bg) in [
                ("base", ramp.base),
                ("panel", ramp.panel),
                ("raised", ramp.raised),
                ("accent_soft", ramp.accent_soft),
            ] {
                let ratio = contrast(ramp.accent, bg);
                assert!(
                    ratio >= 3.0,
                    "{}: focus ring on {bg_name} is {ratio:.2}:1, below 3:1",
                    ramp.key
                );
            }
            let focus_border = contrast(ramp.on_accent, ramp.accent);
            assert!(
                focus_border >= 3.0,
                "{}: focused primary border is {focus_border:.2}:1, below 3:1",
                ramp.key
            );
        }
    }
}
