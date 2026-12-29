//! The About group of Settings: the installed family in the list, the selected
//! member in the detail. The screen itself is `warpui_kit_core::about`; this
//! module keeps the one piece of state it needs and the effects behind its
//! verbs.
//!
//! `FlowApp` has no About fields and `window.rs` is not this module's to edit,
//! so the selection and the scanned members live in a small `Entity` created on
//! the first About frame and kept alive by a gpui global: a row press updates
//! that entity, and the window repaint follows. The list is seeded with the
//! running app's own build facts, so the first frame says who this is; the
//! background scan replaces it with the siblings that answer `--version`.

use gpui::prelude::*;
use gpui::{
    AnyElement, App, ClickEvent, ClipboardItem, Context, Entity, Global, SharedString, Window, div,
    px,
};
use warpui_kit_core::about::{self, AppId, Member};
use warpui_kit_core::{A11y as _, icon, shell};

use crate::theme;
use crate::ui::screens::settings::{SettingsGroup, settings_empty_line};

use crate::ui::window::FlowApp;

/// This app's own license, shown by the Legal card's View license in the
/// family's modal rather than sent to the browser.
const LICENSE: &str = include_str!("../../LICENSE");

/// What About holds between frames: the selected member and the installed
/// family.
struct AboutState {
    selected: AppId,
    members: Vec<Member>,
}

impl AboutState {
    fn new() -> Self {
        let build = warpui_kit_core::build_info!();
        Self {
            selected: AppId::Flow,
            members: vec![about::current_member(AppId::Flow, &build)],
        }
    }
}

/// The About state's app-wide handle. The window has no field for it, and this
/// module may not edit `window.rs`; the global keeps the entity alive across
/// frames, and the first About frame creates it.
struct AboutHandle(Entity<AboutState>);

impl Global for AboutHandle {}

fn about_state(cx: &mut Context<FlowApp>) -> Entity<AboutState> {
    if let Some(handle) = cx.try_global::<AboutHandle>() {
        return handle.0.clone();
    }
    let state = cx.new(|_| AboutState::new());
    cx.set_global(AboutHandle(state.clone()));
    start_scan(state.clone(), cx);
    state
}

/// Probe the installed siblings once per launch, off the UI thread: each one is
/// a `--version` process, so the frame path cannot ask for it. The running app
/// is in the seeded list either way, and the answer replaces the whole list.
fn start_scan(state: Entity<AboutState>, cx: &mut Context<FlowApp>) {
    let build = warpui_kit_core::build_info!();
    cx.spawn(async move |this, cx| {
        let members = cx
            .background_executor()
            .spawn(async move { about::detect_installed(AppId::Flow, &build) })
            .await;
        state.update(cx, |state, _| state.members = members);
        let _ = this.update(cx, |_, cx| cx.notify());
    })
    .detach();
}

impl FlowApp {
    /// The About group: the installed members in the list (this app seeded
    /// from the build facts, the siblings from the one background scan), the
    /// selected one's identity, Build and Legal cards in the detail. It opens
    /// on Flow, the app you are in.
    pub(crate) fn render_about(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let current = AppId::Flow;
        let state = about_state(cx);
        let (selected, members) = {
            let state = state.read(cx);
            (state.selected, state.members.clone())
        };
        let width = shell::clamp_list_width(self.list_width);

        if self.about_license.is_none() {
            self.about_license = Some(warpui_kit_markdown::read_only_document(
                SharedString::from(LICENSE),
                window,
                cx,
            ));
        }

        let entity = cx.entity();
        let pick_state = state.clone();
        let pick = entity.clone();
        let on_pick = move |id: AppId, _: &ClickEvent, _: &mut Window, cx: &mut App| {
            pick_state.update(cx, |state, _| state.selected = id);
            pick.update(cx, |_, cx| cx.notify());
        };
        // The title-bar query narrows the installed family by member name
        // (case-insensitive, every term must occur). The About header, the
        // selected member's Build and Legal cards and the license stay: the
        // filter is for the list, not for the page around it.
        let query = self.query.trim().to_owned();
        let filtered = filter_about_members(&members, &query);
        let list = if !query.is_empty() && filtered.is_empty() {
            // Nothing answers the query: one honest line naming it, in the
            // family list's place; the detail still shows the picked member.
            shell::list_pane(width)
                .debug_selector(|| "about-list".into())
                .child(settings_empty_line(&query, "flow-settings-empty"))
        } else {
            about::list(width, selected, current, &filtered, on_pick)
        };

        let act_state = state.clone();
        let on_action =
            move |action: about::Action, _: &ClickEvent, _: &mut Window, cx: &mut App| {
                apply_action(action, &act_state, cx);
            };
        let open_state = state;
        let license_app = entity.clone();
        let on_link = move |link: about::Link, _: &ClickEvent, _: &mut Window, cx: &mut App| {
            if link == about::Link::License {
                // the family's modal, not a browser tab
                license_app.update(cx, |this, cx| {
                    this.about_license_open = true;
                    cx.notify();
                });
                return;
            }
            let selected = open_state.read(cx).selected;
            cx.open_url(&link.url(about::app(selected)));
        };

        let back = div()
            .id("flow-about-back")
            .debug_selector(|| "flow-about-back".into())
            .a11y_button("Back to settings")
            .tab_index(0)
            .cursor_pointer()
            .flex()
            .items_center()
            .gap(px(4.))
            .h(px(theme::scaled(24.)))
            .px(px(theme::scaled(4.)))
            .rounded(px(6.))
            .text_size(px(theme::font_sub()))
            .text_color(theme::text_muted())
            .hover(|style| style.text_color(theme::text()))
            .focus_visible(|style| style.bg(theme::raised()))
            .on_click(cx.listener(|this, _, _, cx| {
                this.settings_group = SettingsGroup::default();
                cx.notify();
            }))
            .on_key_down(cx.listener(|this, event: &gpui::KeyDownEvent, _, cx| {
                if matches!(event.keystroke.key.as_str(), "enter" | "space" | " ") {
                    this.settings_group = SettingsGroup::default();
                    cx.notify();
                    cx.stop_propagation();
                }
            }))
            .child(icon(
                "icons/icon-arrow-left.svg",
                px(theme::icon_tiny()),
                theme::text_muted(),
            ))
            .child("Back to settings");

        div()
            .flex()
            .flex_col()
            .flex_1()
            .min_w_0()
            .min_h_0()
            .child(
                div()
                    .px(px(theme::scaled(shell::DETAIL_PADDING)))
                    .pt(px(theme::scaled(12.)))
                    .child(back),
            )
            .child(
                shell::panes()
                    .flex_1()
                    .min_h_0()
                    .min_w_0()
                    .debug_selector(|| "flow-about".into())
                    .child(list)
                    .child(about::detail(
                        selected,
                        current,
                        &members,
                        "Open Station",
                        on_action,
                        on_link,
                    )),
            )
            .into_any_element()
    }
}

/// The family list narrowed by the title-bar query, leaving the full member
/// list intact so the detail, its links and Copy version still resolve the
/// picked member rather than the first match (C13).
fn filter_about_members(members: &[Member], query: &str) -> Vec<Member> {
    let query = query.trim();
    if query.is_empty() {
        return members.to_vec();
    }
    members
        .iter()
        .filter(|member| {
            crate::ui::search::matches(&format!("{} {}", member.app.name, member.app.short), query)
        })
        .cloned()
        .collect()
}

/// What the About detail's buttons do. Flow can launch its siblings but cannot
/// reach Station's Tools page, so SnapIt's "Open controls" here means "open
/// Station".
fn apply_action(action: about::Action, state: &Entity<AboutState>, cx: &mut App) {
    match action {
        about::Action::ReleaseNotes => {
            let url = format!("{}/releases", about::repository());
            cx.open_url(&url);
        }
        about::Action::OpenApp(id) => open_sibling(about::app(id).binary),
        about::Action::SnapIt => open_sibling("warp-station"),
        about::Action::CopyVersion => {
            let line = {
                let state = state.read(cx);
                about::selected_member(&state.members, state.selected, AppId::Flow)
                    .map(Member::version_line)
            };
            if let Some(line) = line {
                cx.write_to_clipboard(ClipboardItem::new_string(line));
            }
        }
    }
}

fn open_sibling(binary: &'static str) {
    if let Err(error) = warpui_kit_platform::sibling::open(binary) {
        tracing::warn!("about: {error}");
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn filter_only_narrows_the_list_and_never_steals_the_picked_member() {
        let build = warpui_kit_core::build_info!();
        let members = vec![
            about::current_member(AppId::Flow, &build),
            about::current_member(AppId::Station, &build),
        ];
        let selected = AppId::Flow;

        let narrowed = filter_about_members(&members, "station");
        assert_eq!(narrowed.len(), 1);
        assert_eq!(narrowed[0].id(), AppId::Station);
        // Detail and Copy version resolve on the full list, so both still land
        // on the picked member even though it is absent from the narrowed list.
        assert_eq!(
            about::selected_member(&members, selected, AppId::Flow).map(Member::id),
            Some(AppId::Flow),
        );

        let empty = filter_about_members(&members, "zzzz");
        assert!(empty.is_empty());
        assert_eq!(
            about::selected_member(&members, selected, AppId::Flow).map(Member::id),
            Some(AppId::Flow),
        );

        assert_eq!(filter_about_members(&members, "  ").len(), 2);
        assert_eq!(
            members.len(),
            2,
            "the source list is not consumed or mutated"
        );
    }
}
