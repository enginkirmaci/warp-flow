//! The settings screen: this app's own knobs, where its files live, whether its
//! door is up, and the About page the rail no longer carries.
//!
//! The design's settings page is a flat list of rows — label and description on
//! the left, the control on the right, a hairline between them, no cards — so
//! this screen uses the kit's row vocabulary rather than the run screen's
//! sections. It holds only what `~/.warp/flow/settings.json` persists: the one
//! switch here is the shared motion choice. What belongs to a *repository* —
//! its gates and its workflow template — is the Repos section's, and the head
//! says so on purpose.
//!
//! The About group is the exception: its page is the family's installed table,
//! this build and the license, so the window composes it from
//! [`crate::ui::about`] and this screen only owns the group's row. That keeps
//! every rail destination a Settings group without a fourth rail item.

use gpui::prelude::*;
use gpui::{
    AnyElement, Context, FocusHandle, FontWeight, IntoElement, Render, ScrollHandle, SharedString,
    Window, div, px,
};
use gpui_kit::TestSupportExt as _;
use warp_flow_core::isolation::materialize::AgentState;
use warpui_kit_core::{controls, motion, settings as kit, shell};

use crate::door;
use crate::isolation_install;
use crate::paths::AppPaths;
use crate::store::{self, display_path};
use crate::theme;

use super::ScreenRun;

/// The settings page's groups. The section's list holds one row per group —
/// the design's "rail + list + detail" applies to Settings too — and the detail
/// shows the selected group's rows.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SettingsGroup {
    /// Type, palette and motion.
    #[default]
    Appearance,
    /// Which run events the window announces, and the desktop channel.
    Notifications,
    /// The door, and the run it drives.
    Engine,
    /// Flow agents installed on this machine, including orphaned installs.
    Agents,
    /// Where the app keeps its files, and this build.
    Files,
    /// The installed family, this build and the license. Its page is
    /// [`crate::ui::about`]'s, not this screen's: the window composes it.
    About,
}

/// One switch in the Notifications group: the labels, the current value and
/// the field it writes. A struct because seven pieces would otherwise be a
/// seven-argument call with no name for any of them.
struct NotificationRow {
    switch: &'static str,
    label: &'static str,
    row: &'static str,
    description: &'static str,
    on: bool,
    first: bool,
    set: fn(&mut store::Notifications, bool),
}

/// The Agents group's searchable row, shared by the group table and the page
/// so the row drawn and the words that keep it cannot drift.
const AGENTS_ROW: (&str, &str) = (
    "Agent installs",
    "Flow agents this machine installed under ~/.warp/flow/agents. An install whose flow no \
     longer has its agent policy is listed as an orphan with Remove.",
);

/// One machine install as the Agents group lists it: the recorded state and,
/// when its flow no longer carries the policy, why it is orphaned.
struct InstalledAgent {
    state: AgentState,
    orphan: Option<String>,
}

impl SettingsGroup {
    /// Every group, in the list's order.
    pub const ALL: [Self; 6] = [
        Self::Appearance,
        Self::Notifications,
        Self::Engine,
        Self::Agents,
        Self::Files,
        Self::About,
    ];

    /// A stable key for debug selectors and state.
    pub fn key(self) -> &'static str {
        match self {
            Self::Appearance => "appearance",
            Self::Notifications => "notifications",
            Self::Engine => "engine",
            Self::Agents => "agents",
            Self::Files => "files",
            Self::About => "about",
        }
    }

    /// The row's word, and the detail's title.
    pub fn label(self) -> &'static str {
        match self {
            Self::Appearance => "Appearance",
            Self::Notifications => "Notifications",
            Self::Engine => "Engine",
            Self::Agents => "Agents",
            Self::Files => "Files",
            Self::About => "About",
        }
    }

    /// The row's second line.
    pub fn blurb(self) -> &'static str {
        match self {
            Self::Appearance => "Text size, palette and motion.",
            Self::Notifications => {
                "Which run events the window announces, and whether the desktop hears them."
            }
            Self::Engine => "The door warp-agent reads, and the runs this window drives.",
            Self::Agents => "Flow agents installed on this machine and any orphaned installs.",
            Self::Files => "Where the settings and logs live, and this build.",
            Self::About => "The installed family, this build and the license.",
        }
    }

    /// Everything this group is searchable by: its label, its blurb, and the
    /// label and description of every row it shows. One vocabulary, so the
    /// group list and the detail's rows cannot disagree about what a query
    /// reaches.
    pub fn search_text(self) -> String {
        let mut text = self.heading_text();
        for (label, description) in self.rows() {
            text.push_str(label);
            text.push(' ');
            text.push_str(description);
            text.push(' ');
        }
        text
    }

    /// Whether `label` and `description` (one row) answer `query`, by the
    /// suite's case-insensitive all-terms rule.
    pub fn row_matches(label: &str, description: &str, query: &str) -> bool {
        crate::ui::search::matches(&format!("{label} {description}"), query)
    }

    /// The group's own words: its label and blurb.
    fn heading_text(self) -> String {
        format!("{} {}", self.label(), self.blurb())
    }

    /// The label and description of every row this group shows, in the page's
    /// order. `render` builds each row from its entry here and filters by the
    /// same words, so the row that is drawn and the words that keep it cannot
    /// drift apart. The About group's page is [`crate::ui::about`]'s, so it has
    /// none of its own.
    pub fn rows(self) -> &'static [(&'static str, &'static str)] {
        match self {
            Self::Appearance => &[
                (
                    "Text size",
                    "Small, Normal, Large or Larger. Every text step, padding and icon follows \
                     it, and the floor of 12 px holds at every size.",
                ),
                (
                    "Palette",
                    "Copper, Plum, Pine, Blue or Gray. The accent follows the ramp, and every app \
                     in the suite reads the same choice at its next start.",
                ),
                (
                    "Reduce motion",
                    "Turns off transitions and keeps every spinner still. A busy surface keeps \
                     its word.",
                ),
            ],
            Self::Notifications => &[
                (
                    "Questions",
                    "A run that stopped to ask you something draws a card in the window.",
                ),
                (
                    "Blocked runs",
                    "A run that stopped and cannot advance until someone looks at it.",
                ),
                (
                    "Finished runs",
                    "A run that reached done or merged, so a long queue has an end in sight.",
                ),
                (
                    "Desktop notifications",
                    "Send an enabled event to the desktop too, so another window hears about it.",
                ),
            ],
            Self::Engine => &[(
                "Warp Flow's door",
                "warp-agent's Flow sheet reads this door to show what waits on you.",
            )],
            Self::Agents => &[(AGENTS_ROW.0, AGENTS_ROW.1)],
            Self::Files => &[
                (
                    "This app's folder",
                    "Settings and the door's endpoint files. Delete it and the app starts clean.",
                ),
                (
                    "Logs",
                    "Shared with the rest of the suite; one rolling file per app.",
                ),
                (
                    "Version",
                    "The repository's commit hook moves the patch number; the binary carries what \
                     it was built from.",
                ),
            ],
            Self::About => &[],
        }
    }
}

/// This app's own settings: reduced motion, and anything else that is the
/// window's rather than a repository's.
pub struct SettingsScreen {
    /// The window's settings document; the only thing here that persists.
    settings: store::Settings,
    /// The run this screen shows. Settings do not depend on it, but the screen
    /// sits in a run's rail, so it accepts it and keeps the identity for the
    /// head.
    run: Option<ScreenRun>,
    /// The group the section's list selected. `None` draws the whole page,
    /// which is what a screen built outside the shell shows.
    group: Option<SettingsGroup>,
    /// The door's live port, read on every `show`: `None` is "not published".
    door_port: Option<u16>,
    /// The flow agents installed on this machine, with any orphan reason.
    agents: Vec<InstalledAgent>,
    agents_error: Option<String>,
    agents_notice: Option<String>,
    /// The agent whose explicit Remove is running off the UI thread.
    agents_busy: Option<String>,
    /// The title-bar query as it applies to this screen: view state only, set
    /// by the window before each frame from its one search field. Never saved.
    filter: String,
    scroll: ScrollHandle,
    focus: FocusHandle,
}

/// The one honest empty line a Settings query prints when nothing matches,
/// naming the query the person typed. The group list and the detail's rows
/// both use it so the message cannot disagree with itself.
pub(crate) fn settings_empty_line(query: &str, selector: &'static str) -> AnyElement {
    let message = format!("No settings match \u{201c}{}\u{201d}.", query.trim());
    div()
        .id(selector)
        .debug_selector(move || selector.into())
        .role(gpui::Role::Status)
        .aria_label(message.clone())
        // the suite's observation API registers the node, which is what lets
        // a probe (and a screen reader) find the empty line by its words
        .test_support()
        .flex()
        .flex_shrink_0()
        .px(px(16.))
        .py(px(12.))
        .text_size(px(theme::font_body()))
        .text_color(theme::text_muted())
        .child(message)
        .into_any_element()
}

impl SettingsScreen {
    /// A screen with no run. Applies the persisted motion choice once, so a
    /// relaunch honours it before the person opens this screen.
    pub fn new(settings: store::Settings, cx: &mut Context<Self>) -> Self {
        // The window's boot passes `false` to the kit's bootstrap because that
        // call happens before this screen exists; the persisted choice and the
        // desktop's own preference are applied here instead, once.
        motion::set_reduced(settings.reduce_motion || motion::system_prefers_reduced());
        let (agents, agents_error) = read_installed_agents();
        Self {
            settings,
            run: None,
            group: None,
            door_port: door::read_endpoint().map(|(port, _token)| port),
            agents,
            agents_error,
            agents_notice: None,
            agents_busy: None,
            filter: String::new(),
            scroll: ScrollHandle::new(),
            focus: cx.focus_handle(),
        }
    }

    /// The title-bar query as this screen applies it. The window calls this
    /// before every frame from its one search field; the value is view state
    /// and is never persisted.
    pub fn set_filter(&mut self, query: &str, cx: &mut Context<Self>) {
        if self.filter == query {
            return;
        }
        let trimmed = query.trim();
        self.filter = trimmed.to_owned();
        cx.notify();
    }

    /// Show `run`. Settings are the window's, so the run only names the head;
    /// the door's state is re-read because it changes without this screen.
    pub fn show(&mut self, run: ScreenRun, cx: &mut Context<Self>) {
        self.run = Some(run);
        self.door_port = door::read_endpoint().map(|(port, _token)| port);
        if self.group == Some(SettingsGroup::Agents) {
            self.refresh_agents();
        }
        cx.notify();
    }

    /// Show one group, as the settings list selects it. The door's state is
    /// re-read because it changes without this screen.
    pub fn show_group(&mut self, group: SettingsGroup, cx: &mut Context<Self>) {
        self.door_port = door::read_endpoint().map(|(port, _token)| port);
        if self.group == Some(group) {
            return;
        }
        self.group = Some(group);
        if group == SettingsGroup::Agents {
            self.agents_notice = None;
            self.agents_error = None;
            self.refresh_agents();
        }
        cx.notify();
    }

    /// Re-read the machine's flow-agent records for the Agents group.
    fn refresh_agents(&mut self) {
        let (agents, error) = read_installed_agents();
        self.agents = agents;
        self.agents_error = error;
    }

    /// **Remove** an orphaned install: uninstall the agent's machine files and
    /// its record, off the UI thread. Never automatic.
    fn remove_orphan(&mut self, agent: String, cx: &mut Context<Self>) {
        if self.agents_busy.is_some() {
            return;
        }
        self.agents_notice = None;
        self.agents_error = None;
        self.agents_busy = Some(agent.clone());
        cx.spawn(async move |this, cx| {
            let work_agent = agent.clone();
            let result = cx
                .background_executor()
                .spawn(async move { isolation_install::uninstall_agent(&work_agent) })
                .await;
            let _ = this.update(cx, |this, cx| {
                this.agents_busy = None;
                this.refresh_agents();
                match result {
                    Ok(()) => {
                        this.agents_notice =
                            Some(format!("Removed agent `{agent}` and its machine files."));
                        this.agents_error = None;
                    }
                    Err(error) => {
                        this.agents_error = Some(error);
                    }
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    /// The Agents group's rows: the summary, then orphaned installs with an
    /// explicit Remove, then the live installs as quiet facts.
    fn agents_rows(&mut self, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let mut rows = Vec::new();
        let orphan_count = self
            .agents
            .iter()
            .filter(|item| item.orphan.is_some())
            .count();
        let summary = if self.agents.is_empty() {
            "None installed".to_owned()
        } else {
            format!("{} installed · {orphan_count} orphaned", self.agents.len())
        };
        rows.push(kit::row_with_desc(
            "settings-row-agents",
            AGENTS_ROW.0,
            AGENTS_ROW.1,
            mono_value(&summary),
            true,
        ));
        if let Some(agent) = &self.agents_busy {
            rows.push(status_line(
                "settings-agents-busy",
                &format!("Removing agent `{agent}`…"),
                theme::text_dim(),
            ));
        }
        if let Some(notice) = &self.agents_notice {
            rows.push(status_line("settings-agents-notice", notice, theme::ADD));
        }
        if let Some(error) = &self.agents_error {
            rows.push(status_line("settings-agents-error", error, theme::DANGER));
        }
        if self.agents.is_empty() {
            rows.push(status_line(
                "settings-agents-empty",
                "No flow agents are installed on this machine.",
                theme::text_dim(),
            ));
            return rows;
        }
        if orphan_count == 0 {
            rows.push(status_line(
                "settings-orphans-none",
                "No orphaned installs.",
                theme::text_dim(),
            ));
        }
        let busy = self.agents_busy.is_some();
        for (orphan_index, item) in self
            .agents
            .iter()
            .filter(|item| item.orphan.is_some())
            .enumerate()
        {
            let agent = item.state.agent.clone();
            let label = format!("Orphaned agent {}", item.state.agent);
            let description = format!(
                "flow `{}` in {} — {}",
                item.state.flow,
                item.state.repo.as_deref().unwrap_or("no repository"),
                item.orphan.as_deref().unwrap_or("its policy is gone")
            );
            let selector = format!("settings-orphan-{orphan_index}-remove");
            let button = controls::button(
                format!("{selector}-button"),
                "Remove",
                controls::BtnKind::Outline,
                theme::accent(),
                theme::font_control(),
                !busy,
                cx.listener(move |this, _, _, cx| this.remove_orphan(agent.clone(), cx)),
            );
            let control = div()
                .id(SharedString::from(selector.clone()))
                .debug_selector(move || selector.clone())
                .test_support()
                .child(button);
            rows.push(kit::row_with_desc(
                format!("settings-orphan-row-{orphan_index}"),
                label,
                description,
                control,
                false,
            ));
        }
        for (live_index, item) in self
            .agents
            .iter()
            .filter(|item| item.orphan.is_none())
            .enumerate()
        {
            let label = format!("Agent {}", item.state.agent);
            let description = format!(
                "flow `{}` in {} — installed on this machine",
                item.state.flow,
                item.state.repo.as_deref().unwrap_or("no repository")
            );
            rows.push(kit::row_with_desc(
                format!("settings-agent-row-{live_index}"),
                label,
                description,
                mono_value("Installed"),
                false,
            ));
        }
        rows
    }

    /// The switch: take effect at once, then persist.
    fn set_reduce_motion(&mut self, on: bool, cx: &mut Context<Self>) {
        self.settings.reduce_motion = on;
        motion::set_reduced(on || motion::system_prefers_reduced());
        store::Settings::update(|saved| saved.reduce_motion = on);
        cx.refresh_windows();
        cx.notify();
    }

    // ---- rows --------------------------------------------------------------

    /// The type ladder: the family's four steps, applied at once.
    fn text_size_row(&self) -> AnyElement {
        kit::row_with_desc(
            "settings-row-text-size",
            "Text size",
            "Small, Normal, Large or Larger. Every text step, padding and icon follows it, and \
             the floor of 12 px holds at every size.",
            warpui_kit_core::text_size_control(),
            true,
        )
    }

    /// The palette: one segment per ramp, applied at once, shared with the rest
    /// of the family through `~/.warp/ui.json`.
    fn palette_row(&self) -> AnyElement {
        kit::row_with_desc(
            "settings-row-palette",
            "Palette",
            "Copper, Plum, Pine, Blue or Gray. The accent follows the ramp, and every app in \
             the suite reads the same choice at its next start.",
            warpui_kit_core::palette_control(),
            false,
        )
    }

    fn motion_row(&mut self, cx: &mut Context<Self>) -> AnyElement {
        kit::switch_row_with_desc(
            "settings-switch-reduce-motion",
            "Reduce motion",
            "settings-row-reduce-motion",
            "Turns off transitions and keeps every spinner still. A busy surface keeps its word.",
            self.settings.reduce_motion,
            true,
            cx.listener(|this, on: &bool, _window, cx| {
                this.set_reduce_motion(*on, cx);
            }),
        )
    }

    /// One notification switch: take effect at once, then persist.
    ///
    /// The window reads the document when it has something to announce, so a
    /// switch flipped here changes the very next event, not only the next
    /// launch.
    fn notification_row(&mut self, row: NotificationRow, cx: &mut Context<Self>) -> AnyElement {
        kit::switch_row_with_desc(
            row.switch,
            row.label,
            row.row,
            row.description,
            row.on,
            row.first,
            cx.listener(move |this, checked: &bool, _window, cx| {
                (row.set)(&mut this.settings.notifications, *checked);
                let checked = *checked;
                store::Settings::update(|saved| {
                    (row.set)(&mut saved.notifications, checked);
                });
                cx.notify();
            }),
        )
    }

    fn folder_row(&self) -> AnyElement {
        let folder = AppPaths::config_dir();
        kit::row_with_desc(
            "settings-row-folder",
            "This app's folder",
            "Settings and the door's endpoint files. Delete it and the app starts clean.",
            mono_value(&display_path(&folder)),
            false,
        )
    }

    fn logs_row(&self) -> AnyElement {
        let logs = AppPaths::logs_dir();
        kit::row_with_desc(
            "settings-row-logs",
            "Logs",
            "Shared with the rest of the suite; one rolling file per app.",
            mono_value(&display_path(&logs)),
            false,
        )
    }

    fn door_row(&self) -> AnyElement {
        let (value, desc) = match self.door_port {
            Some(port) => (
                format!("Listening on 127.0.0.1:{port}"),
                "warp-agent's Flow sheet reads this door to show what waits on you.",
            ),
            None => (
                "Not published".to_owned(),
                "The door is down; warp-agent's Flow sheet says so and retries.",
            ),
        };
        kit::row_with_desc(
            "settings-row-door",
            "Warp Flow's door",
            desc,
            div()
                .flex()
                .items_center()
                .gap(px(6.))
                .child(
                    div()
                        .size(px(7.))
                        .rounded_full()
                        .bg(if self.door_port.is_some() {
                            theme::ADD
                        } else {
                            theme::text_muted()
                        }),
                )
                .child(mono_value(&value))
                .into_any_element(),
            false,
        )
    }

    fn version_row(&self) -> AnyElement {
        kit::row_with_desc(
            "settings-row-version",
            "Version",
            "The repository's commit hook moves the patch number; the binary carries what it was built from.",
            mono_value(&format!("{} (warp-flow)", env!("CARGO_PKG_VERSION"))),
            false,
        )
    }
}

impl Render for SettingsScreen {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // The kit's rows need the document's state, so they are built here; a
        // screen with no run still draws, which is what the rail's Settings row
        // opens on a bare launch.
        // one group at a time in the shell's settings list; the whole page when
        // a probe builds this screen on its own. A non-empty title-bar query
        // then hides every row it does not name.
        let query = self.filter.clone();
        let open_group = self.group;
        let shown = move |group: SettingsGroup| open_group.is_none_or(|open| open == group);
        // Every row is filtered by its own entry in `SettingsGroup::rows`, the
        // same table the group list searches: one vocabulary, so a group kept
        // for a row and the row itself agree. `rows` is indexed in page order;
        // a missing entry never happens and would hide the row rather than
        // show an unfiltered one.
        let answers = |group: SettingsGroup, index: usize| {
            SettingsGroup::rows(group)
                .get(index)
                .is_some_and(|(label, description)| {
                    SettingsGroup::row_matches(label, description, &query)
                })
        };
        let mut rows = Vec::new();
        if shown(SettingsGroup::Appearance) {
            if answers(SettingsGroup::Appearance, 0) {
                rows.push(self.text_size_row());
            }
            if answers(SettingsGroup::Appearance, 1) {
                rows.push(self.palette_row());
            }
            if answers(SettingsGroup::Appearance, 2) {
                rows.push(self.motion_row(cx));
            }
        }
        if shown(SettingsGroup::Notifications) {
            let prefs = self.settings.notifications.clone();
            let notifications = [
                NotificationRow {
                    switch: "settings-switch-notify-waiting",
                    label: "Questions",
                    row: "settings-row-notify-waiting",
                    description: "A run that stopped to ask you something draws a card in the \
                                  window.",
                    on: prefs.waiting,
                    first: true,
                    set: |prefs, on| prefs.waiting = on,
                },
                NotificationRow {
                    switch: "settings-switch-notify-blocked",
                    label: "Blocked runs",
                    row: "settings-row-notify-blocked",
                    description: "A run that stopped and cannot advance until someone looks at \
                                  it.",
                    on: prefs.blocked,
                    first: false,
                    set: |prefs, on| prefs.blocked = on,
                },
                NotificationRow {
                    switch: "settings-switch-notify-finished",
                    label: "Finished runs",
                    row: "settings-row-notify-finished",
                    description: "A run that reached done or merged, so a long queue has an end \
                                  in sight.",
                    on: prefs.finished,
                    first: false,
                    set: |prefs, on| prefs.finished = on,
                },
                NotificationRow {
                    switch: "settings-switch-notify-desktop",
                    label: "Desktop notifications",
                    row: "settings-row-notify-desktop",
                    description: "Send an enabled event to the desktop too, so another window \
                                  hears about it.",
                    on: prefs.desktop,
                    first: false,
                    set: |prefs, on| prefs.desktop = on,
                },
            ];
            for (index, row) in notifications.into_iter().enumerate() {
                // the drawn row's own words and the table's must agree
                debug_assert_eq!(
                    SettingsGroup::rows(SettingsGroup::Notifications).get(index),
                    Some(&(row.label, row.description)),
                    "the notification row and the search vocabulary disagree"
                );
                if answers(SettingsGroup::Notifications, index) {
                    rows.push(self.notification_row(row, cx));
                }
            }
        }
        if shown(SettingsGroup::Engine) && answers(SettingsGroup::Engine, 0) {
            rows.push(self.door_row());
        }
        if shown(SettingsGroup::Agents) && answers(SettingsGroup::Agents, 0) {
            rows.extend(self.agents_rows(cx));
        }
        if shown(SettingsGroup::Files) {
            if answers(SettingsGroup::Files, 0) {
                rows.push(self.folder_row());
            }
            if answers(SettingsGroup::Files, 1) {
                rows.push(self.logs_row());
            }
            if answers(SettingsGroup::Files, 2) {
                rows.push(self.version_row());
            }
        }
        // A group is open and none of its rows answers the query: one honest
        // line naming the query, in the detail's place.
        let empty = self.group.is_some() && rows.is_empty() && !query.is_empty();
        let head = div()
            .flex_shrink_0()
            .border_b_1()
            .border_color(theme::hairline())
            .px(px(shell::DETAIL_PADDING))
            .py_4()
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(2.))
                    .child(
                        div()
                            .debug_selector(|| "flow-screen-settings".into())
                            .text_size(px(theme::font_screen_title()))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(theme::text())
                            .child(self.group.map_or("Settings", SettingsGroup::label)),
                    )
                    .child(
                        div()
                            .text_size(px(theme::font_sub()))
                            .text_color(theme::text_dim())
                            .child(match self.group {
                                Some(group) => group.blurb(),
                                None => {
                                    "How this window draws, where it keeps its files and whether \
                                     its door is up. Repositories, gates and workflow templates \
                                     belong to Repos."
                                }
                            }),
                    ),
            );
        let body = div()
            .id("flow-settings-scroll")
            .track_focus(&self.focus)
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .track_scroll(&self.scroll)
            .p(px(shell::DETAIL_PADDING))
            .child(
                div()
                    .w_full()
                    .min_w_0()
                    .max_w(px(shell::READING_WIDTH))
                    .when(empty, |pane| {
                        pane.child(settings_empty_line(
                            &self.filter,
                            "flow-settings-detail-empty",
                        ))
                    })
                    .when(!empty, |pane| pane.child(kit::rows(rows))),
            );
        div()
            .flex()
            .flex_col()
            .flex_1()
            .min_w_0()
            .h_full()
            .bg(theme::surface())
            .child(head)
            .child(body)
    }
}

/// A right-hand value in the mono face: a path, a port, a version.
fn mono_value(text: &str) -> AnyElement {
    div()
        .min_w_0()
        .max_w(px(360.))
        .overflow_hidden()
        .whitespace_nowrap()
        .text_ellipsis()
        .font_family(theme::code_font())
        .text_size(px(theme::font_mono_meta()))
        .text_color(theme::text_dim())
        .child(SharedString::from(text.to_owned()))
        .into_any_element()
}

/// The machine's flow-agent installs, each with its orphan reason.
fn read_installed_agents() -> (Vec<InstalledAgent>, Option<String>) {
    match isolation_install::installed_agents() {
        Ok(states) => (
            states
                .into_iter()
                .map(|state| {
                    let orphan = isolation_install::orphan_reason(&state);
                    InstalledAgent { state, orphan }
                })
                .collect(),
            None,
        ),
        Err(error) => (Vec::new(), Some(error)),
    }
}

/// A quiet status or fact line in the Settings list, under its own selector.
fn status_line(selector: &'static str, text: &str, color: gpui::Rgba) -> AnyElement {
    div()
        .id(selector)
        .debug_selector(move || selector.into())
        .role(gpui::Role::Status)
        .aria_label(text.to_owned())
        .test_support()
        .flex()
        .items_center()
        .flex_shrink_0()
        .min_h(px(shell::scaled(36.)))
        .py(px(8.))
        .text_size(px(theme::font_sub()))
        .text_color(color)
        .whitespace_normal()
        .child(text.to_owned())
        .into_any_element()
}
