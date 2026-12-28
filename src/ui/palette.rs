//! The global command palette (`Ctrl+P`) and the contextual action panel
//! (`Ctrl+Shift+A`).
//!
//! One surface, two modes. The command palette lists every active run, every
//! repository, every flow, the three sections and the actions the window can
//! perform right now. The action panel lists only the verbs of the selected
//! run, flow or file, primary first, with destructive verbs marked and every
//! refused verb carrying its reason. Both modes use the same list, the same
//! filter, the same keyboard cursor and the same activation path, so a row
//! reached by arrows and Enter is the row a click runs.
//!
//! Every action goes through the window's existing seam: the run plan's
//! eligibility, the host's run verbs, the shared review confirmation and the
//! flow/repository routes. No action writes `.scratch` state directly, and a
//! destructive verb (Abandon, Delete) opens a confirmation first; Approve
//! result opens the shared held-result confirmation. Ctrl+K is not touched:
//! it stays the section-local title-bar filter.

use std::path::{Path, PathBuf};

use gpui::prelude::*;
use gpui::{
    AnyElement, App, ClipboardItem, Context, Entity, FocusHandle, KeyDownEvent, MouseButton, Role,
    ScrollHandle, SharedString, Window, div, px, relative,
};
use gpui_kit::TestSupportExt as _;
use gpui_kit::base::A11yDisabledExt as _;
use gpui_kit::component::input::InputState;
use warp_flow_core::flows::FlowRef;
use warpui_kit_core::{A11y as _, field, icon, shell};

use crate::store::{FlowView, Run, RunKey, RunState};
use crate::theme;
use crate::ui::actions::{self, Primary};
use crate::ui::screens::Screen;
use crate::ui::search;
use crate::ui::window::{FlowApp, Section, repo_label};

pub(crate) const PALETTE_PLACEHOLDER: &str =
    "Jump to a run, repository or flow, or choose an action…";
pub(crate) const ACTIONS_PLACEHOLDER: &str = "Filter actions for the selected item…";

/// Which of the two modes the overlay is showing.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PaletteMode {
    /// The grouped global palette: runs, repositories, flows, sections and
    /// actions.
    Command,
    /// The contextual action panel for the selected run, flow or file.
    Actions,
}

/// A destructive action waiting for its confirmation. Both variants open the
/// same confirmation card; the verbs themselves are the existing window seams.
#[derive(Clone, Debug)]
pub(crate) enum PaletteConfirm {
    Abandon { key: RunKey, issue: PathBuf },
    Delete { key: RunKey },
}

/// The palette overlay's memory-only state. Nothing here is persisted; the
/// last-view settings live in `store::Settings`.
pub(crate) struct PaletteState {
    pub(crate) open: bool,
    pub(crate) mode: PaletteMode,
    pub(crate) query: String,
    pub(crate) cursor: usize,
    pub(crate) focus: FocusHandle,
    pub(crate) input: Entity<InputState>,
    pub(crate) scroll: ScrollHandle,
    /// Where focus returns when the overlay closes or cancels.
    pub(crate) return_focus: Option<FocusHandle>,
    /// The destructive confirmation card, while one is up.
    pub(crate) confirm: Option<PaletteConfirm>,
    /// The confirmation's safe-default Cancel focus handle.
    pub(crate) confirm_cancel_focus: FocusHandle,
}

impl PaletteState {
    pub(crate) fn new(
        input: Entity<InputState>,
        focus: FocusHandle,
        confirm_cancel_focus: FocusHandle,
    ) -> Self {
        Self {
            open: false,
            mode: PaletteMode::Command,
            query: String::new(),
            cursor: 0,
            focus,
            input,
            scroll: ScrollHandle::new(),
            return_focus: None,
            confirm: None,
            confirm_cancel_focus,
        }
    }
}

/// One action the palette or action panel can run.
#[derive(Clone, Debug)]
pub(crate) enum PaletteAction {
    OpenRun(RunKey),
    OpenRepo(PathBuf),
    OpenFlow {
        repo: PathBuf,
        flow: Option<FlowRef>,
        path: PathBuf,
    },
    OpenSection(Section),
    NewRun {
        target: PathBuf,
    },
    AddRepository,
    Refresh,
    ShowShortcuts,
    Primary {
        run: RunKey,
        issue: PathBuf,
        primary: Primary,
    },
    Pause {
        issue: PathBuf,
    },
    OpenRunFolder {
        dir: PathBuf,
    },
    CopyRunId {
        id: String,
    },
    ArchiveRun {
        issue: PathBuf,
        archived: bool,
    },
    Explain {
        key: RunKey,
    },
    AbandonRun {
        key: RunKey,
        issue: PathBuf,
    },
    DeleteRun {
        key: RunKey,
    },
    ApproveResult {
        key: RunKey,
    },
    CopyFilePath {
        path: String,
    },
    OpenDirectory {
        dir: PathBuf,
    },
    BackToFlows,
}

/// One row of the overlay: its group, the two lines it draws, whether it may
/// be run, whether it is destructive, and the action it performs.
#[derive(Clone, Debug)]
pub(crate) struct PaletteItem {
    pub(crate) group: &'static str,
    pub(crate) label: String,
    pub(crate) detail: String,
    pub(crate) shortcut: Option<&'static str>,
    pub(crate) enabled: bool,
    pub(crate) reason: Option<String>,
    pub(crate) destructive: bool,
    pub(crate) action: PaletteAction,
}

impl PaletteItem {
    fn new(
        group: &'static str,
        label: impl Into<String>,
        detail: impl Into<String>,
        action: PaletteAction,
    ) -> Self {
        Self {
            group,
            label: label.into(),
            detail: detail.into(),
            shortcut: None,
            enabled: true,
            reason: None,
            destructive: false,
            action,
        }
    }

    fn disabled(mut self, reason: impl Into<String>) -> Self {
        self.enabled = false;
        self.reason = Some(reason.into());
        self
    }

    fn destructive(mut self) -> Self {
        self.destructive = true;
        self
    }

    fn shortcut(mut self, shortcut: &'static str) -> Self {
        self.shortcut = Some(shortcut);
        self
    }

    fn search_text(&self) -> String {
        format!(
            "{} {} {} {}",
            self.group,
            self.label,
            self.detail,
            self.reason.as_deref().unwrap_or_default()
        )
    }

    fn accessible_label(&self) -> String {
        let mut label = format!("{}: {}", self.group, self.label);
        if !self.detail.is_empty() {
            label.push_str(&format!(" — {}", self.detail));
        }
        if self.destructive {
            label.push_str(", destructive");
        }
        if let Some(reason) = &self.reason {
            label.push_str(&format!(", disabled: {reason}"));
        }
        label
    }
}

/// One selected flow, for the action panel and the palette's flow rows.
#[derive(Clone, Debug)]
struct SelectedFlow {
    repo: PathBuf,
    flow: Option<FlowRef>,
    path: PathBuf,
    name: String,
}

/// One selected file, for the action panel's file verbs.
#[derive(Clone, Debug)]
struct SelectedFile {
    label: String,
    path: String,
    directory: Option<PathBuf>,
}

fn flow_label(flow: &FlowView) -> String {
    flow.id
        .clone()
        .filter(|id| !id.trim().is_empty())
        .or_else(|| {
            flow.graph
                .as_ref()
                .map(|graph| graph.name.trim().to_owned())
                .filter(|name| !name.is_empty())
        })
        .or_else(|| {
            flow.path
                .file_name()
                .map(|name| name.to_string_lossy().into_owned())
        })
        .unwrap_or_else(|| "flow".to_owned())
}

fn run_title(run: &Run) -> String {
    let title = run.title.trim();
    if title.is_empty() {
        run.key.id.clone()
    } else {
        title.to_owned()
    }
}

fn run_search_detail(run: &Run) -> String {
    let repo = repo_label(&run.key.repo);
    let step = run.current_step_and_task().0;
    let mut detail = format!("{repo} · {} · {}", run.column.state_word(), run.key.id);
    if !step.trim().is_empty() && step.trim() != "—" {
        detail.push_str(&format!(" · {step}"));
    }
    detail
}

impl FlowApp {
    /// The window's `Ctrl+P`: open the command palette, or close it when it is
    /// already the mode on screen.
    pub(crate) fn toggle_palette(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.palette.open {
            if self.palette.mode == PaletteMode::Command {
                self.close_palette(window, cx);
                return;
            }
            self.close_palette(window, cx);
        }
        self.open_palette(PaletteMode::Command, window, cx);
    }

    /// The window's `Ctrl+Shift+A`: open the contextual action panel for the
    /// selected run, flow or file, or close it when it is already showing.
    pub(crate) fn toggle_action_panel(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.palette.open {
            if self.palette.mode == PaletteMode::Actions {
                self.close_palette(window, cx);
                return;
            }
            self.close_palette(window, cx);
        }
        self.open_palette(PaletteMode::Actions, window, cx);
    }

    /// Open the overlay in `mode`. Blocking forms keep their keyboard: the
    /// palette may open from any section, never over a modal that owns focus.
    pub(crate) fn open_palette(
        &mut self,
        mode: PaletteMode,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.new_run.is_some()
            || self.add_repo.is_some()
            || self.flow_guard_open_for_probe()
            || self.shortcuts_open
            || self.brief_open_for_probe()
            || self.review_modal_open_for_probe()
            || self.palette.confirm.is_some()
        {
            return;
        }
        self.palette.return_focus = window.focused(cx);
        self.palette.open = true;
        self.palette.mode = mode;
        self.palette.query.clear();
        self.palette.cursor = 0;
        self.palette.scroll.set_offset(gpui::point(px(0.), px(0.)));
        let placeholder = match mode {
            PaletteMode::Command => PALETTE_PLACEHOLDER,
            PaletteMode::Actions => ACTIONS_PLACEHOLDER,
        };
        let input = self.palette.input.clone();
        input.update(cx, |state, cx| {
            state.set_value("", window, cx);
            state.set_placeholder(placeholder, window, cx);
        });
        window.focus(&self.palette.focus, cx);
        cx.notify();
    }

    /// Close the overlay and return focus to where it opened from.
    pub(crate) fn close_palette(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.palette.open && self.palette.confirm.is_none() {
            return;
        }
        self.palette.open = false;
        self.palette.mode = PaletteMode::Command;
        self.palette.query.clear();
        self.palette.cursor = 0;
        self.palette.scroll.set_offset(gpui::point(px(0.), px(0.)));
        self.palette.confirm = None;
        if let Some(focus) = self.palette.return_focus.take() {
            window.focus(&focus, cx);
        } else {
            self.focus_screen(window, cx);
        }
        cx.notify();
    }

    /// Close the overlay without handing focus anywhere: a navigation action
    /// takes focus itself.
    fn dismiss_palette(&mut self, cx: &mut Context<Self>) {
        self.palette.open = false;
        self.palette.mode = PaletteMode::Command;
        self.palette.query.clear();
        self.palette.cursor = 0;
        self.palette.confirm = None;
        cx.notify();
    }

    /// The input's Change event: the query is view state of the overlay only.
    pub(crate) fn palette_set_query(&mut self, query: String, cx: &mut Context<Self>) {
        if !self.palette.open {
            return;
        }
        if self.palette.query != query {
            self.palette.query = query;
            self.palette.cursor = 0;
            self.palette.scroll.set_offset(gpui::point(px(0.), px(0.)));
            cx.notify();
        }
    }

    /// The overlay's keys, captured before the input sees an arrow or Enter.
    fn handle_palette_key(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.palette.confirm.is_some() {
            if event.keystroke.key == "escape" {
                self.cancel_palette_confirm(window, cx);
                cx.stop_propagation();
            }
            return;
        }
        if !self.palette.open {
            return;
        }
        let key = event.keystroke.key.as_str();
        let control = event.keystroke.modifiers.control || event.keystroke.modifiers.platform;
        if control && key == "p" {
            self.close_palette(window, cx);
            cx.stop_propagation();
            return;
        }
        if control && key == "k" {
            // Ctrl+K keeps its promise: the section-local title-bar filter.
            self.close_palette(window, cx);
            self.focus_search(window, cx);
            cx.stop_propagation();
            return;
        }
        match key {
            "escape" => {
                self.close_palette(window, cx);
                cx.stop_propagation();
            }
            "up" | "down" | "home" | "end" => {
                let count = self.filtered_palette_items(cx).len();
                if count > 0 {
                    let mut cursor = self.palette.cursor.min(count - 1);
                    cursor = match key {
                        "up" => cursor.saturating_sub(1),
                        "down" => (cursor + 1).min(count - 1),
                        "home" => 0,
                        "end" => count - 1,
                        _ => cursor,
                    };
                    if cursor != self.palette.cursor {
                        self.palette.cursor = cursor;
                        self.palette.scroll.scroll_to_item(cursor);
                        cx.notify();
                    }
                }
                cx.stop_propagation();
            }
            "enter" | "space" => {
                // Plain Space is text in the input unless nothing is typed;
                // Enter always runs the cursor's row.
                if key == "space" && !self.palette.query.is_empty() {
                    return;
                }
                self.activate_palette_cursor(window, cx);
                cx.stop_propagation();
            }
            "tab" => {
                // The input owns the keyboard; rows are reached by the cursor,
                // so Tab does not walk out of the overlay to the window behind.
                cx.stop_propagation();
            }
            _ => {}
        }
    }

    /// Run the row under the cursor, if it is enabled.
    fn activate_palette_cursor(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let items = self.filtered_palette_items(cx);
        let Some(item) = items
            .get(self.palette.cursor.min(items.len().saturating_sub(1)))
            .cloned()
        else {
            return;
        };
        if !item.enabled {
            return;
        }
        self.activate_item(item, window, cx);
    }

    /// Run one enabled row: close the overlay without handing focus away, then
    /// perform its action. Non-navigating actions hand focus back afterwards.
    fn activate_item(&mut self, item: PaletteItem, window: &mut Window, cx: &mut Context<Self>) {
        if !item.enabled {
            return;
        }
        let return_focus = self.palette.return_focus.clone();
        self.dismiss_palette(cx);
        let restores_focus = matches!(
            item.action,
            PaletteAction::Refresh
                | PaletteAction::CopyRunId { .. }
                | PaletteAction::CopyFilePath { .. }
                | PaletteAction::OpenDirectory { .. }
                | PaletteAction::OpenRunFolder { .. }
                | PaletteAction::Primary { .. }
                | PaletteAction::Pause { .. }
                | PaletteAction::ArchiveRun { .. }
                | PaletteAction::Explain { .. }
        );
        self.perform_palette_action(item.action, window, cx);
        if restores_focus {
            if let Some(focus) = return_focus {
                window.focus(&focus, cx);
            } else {
                self.focus_screen(window, cx);
            }
            cx.notify();
        }
    }

    /// Execute one action through the existing window seams. Eligibility is
    /// checked again here, so a stale frame can never dispatch a refused verb.
    fn perform_palette_action(
        &mut self,
        action: PaletteAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match action {
            PaletteAction::OpenRun(key) => self.open_run(key, window, cx),
            PaletteAction::OpenRepo(path) => {
                if self.section != Section::Repos {
                    self.open_section(Section::Repos, window, cx);
                }
                self.select_repo(Some(path), window, cx);
            }
            PaletteAction::OpenFlow { repo, flow, path } => {
                self.open_flow_in_editor(repo, flow, path, window, cx);
            }
            PaletteAction::OpenSection(section) => self.open_section(section, window, cx),
            PaletteAction::NewRun { target } => self.open_new_run(target, window, cx),
            PaletteAction::AddRepository => self.open_add_repo(window, cx),
            PaletteAction::Refresh => self.refresh_now(cx),
            PaletteAction::ShowShortcuts => self.toggle_shortcuts(window, cx),
            PaletteAction::Primary {
                run,
                issue,
                primary,
            } => {
                if matches!(primary, Primary::Start) && self.triage_blocks_start(cx) {
                    return;
                }
                match primary {
                    Primary::Start => self.start_run(issue, cx),
                    Primary::Resume => self.resume_run(issue, cx),
                    Primary::Retry { .. } => self.retry_run(issue, cx),
                }
                self.cursor = Some(run);
            }
            PaletteAction::Pause { issue } => self.pause_run(issue, cx),
            PaletteAction::OpenRunFolder { dir } => self.open_run_folder_action(dir, cx),
            PaletteAction::CopyRunId { id } => {
                cx.write_to_clipboard(ClipboardItem::new_string(id));
                cx.notify();
            }
            PaletteAction::ArchiveRun { issue, archived } => self.archive_run(issue, archived, cx),
            PaletteAction::Explain { key } => self.start_explain(&key, window, cx),
            PaletteAction::AbandonRun { key, issue } => {
                self.open_palette_confirm(PaletteConfirm::Abandon { key, issue }, window, cx);
            }
            PaletteAction::DeleteRun { key } => {
                self.open_palette_confirm(PaletteConfirm::Delete { key }, window, cx);
            }
            PaletteAction::ApproveResult { key } => {
                let Some(run) = self.snapshot.find(&key).cloned() else {
                    return;
                };
                let held = self.host.held_result_eligibility(&run.dir).ok();
                self.open_held_result_modal(key, held, window, cx);
            }
            PaletteAction::CopyFilePath { path } => {
                cx.write_to_clipboard(ClipboardItem::new_string(path));
                cx.notify();
            }
            PaletteAction::OpenDirectory { dir } => self.open_run_folder_action(dir, cx),
            PaletteAction::BackToFlows => self.flow_editor_back(window, cx),
        }
    }

    /// Open the folder in the desktop file manager, reporting a launcher
    /// failure on the run's action-error line rather than swallowing it — the
    /// same behavior the run menu's Open run folder has.
    fn open_run_folder_action(&mut self, dir: PathBuf, cx: &mut Context<Self>) {
        #[cfg(target_os = "windows")]
        let mut command = {
            let mut command = std::process::Command::new("explorer");
            command.arg(&dir);
            command
        };
        #[cfg(not(target_os = "windows"))]
        let mut command = {
            let mut command = std::process::Command::new("xdg-open");
            command.arg(&dir);
            command
        };
        match command.spawn() {
            Ok(_) => self.run_ui.action_error = None,
            Err(error) => {
                self.run_ui.action_error = Some(format!("Could not open the run folder: {error}"));
            }
        }
        cx.notify();
    }

    /// Open the destructive confirmation for `confirm`, focused on its safe
    /// Cancel by default.
    fn open_palette_confirm(
        &mut self,
        confirm: PaletteConfirm,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.palette.confirm = Some(confirm);
        window.focus(&self.palette.confirm_cancel_focus, cx);
        cx.notify();
    }

    /// Cancel the confirmation and hand focus back to the view.
    pub(crate) fn cancel_palette_confirm(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.palette.confirm.take().is_none() {
            return;
        }
        if let Some(focus) = self.palette.return_focus.take() {
            window.focus(&focus, cx);
        } else {
            self.focus_screen(window, cx);
        }
        cx.notify();
    }

    /// Confirm the destructive verb. It runs the existing window seam, never a
    /// direct record write.
    pub(crate) fn confirm_palette_action(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(confirm) = self.palette.confirm.take() else {
            return;
        };
        match confirm {
            PaletteConfirm::Abandon { issue, .. } => self.abandon_run(issue, cx),
            PaletteConfirm::Delete { key } => self.delete_run(key, cx),
        }
        if let Some(focus) = self.palette.return_focus.take() {
            window.focus(&focus, cx);
        } else {
            self.focus_screen(window, cx);
        }
        cx.notify();
    }

    /// The selected run for the action panel and the palette's action rows:
    /// the open run, else the board cursor's run.
    fn selected_run(&self) -> Option<RunKey> {
        if let Some(key) = self
            .selected_run
            .clone()
            .filter(|key| self.snapshot.find(key).is_some())
        {
            return Some(key);
        }
        if self.section == Section::Runs {
            return self
                .cursor
                .clone()
                .filter(|key| self.snapshot.find(key).is_some());
        }
        None
    }

    /// The selected flow, when Repos is showing a flow-scoped route or the
    /// repository flow view has a selected card.
    fn selected_flow(&self, cx: &App) -> Option<SelectedFlow> {
        if self.section != Section::Repos {
            return None;
        }
        if let Some(route) = &self.flow_route {
            let name = self
                .snapshot
                .repo(&route.repo)
                .and_then(|repo| repo.flows.iter().find(|flow| flow.path == route.path))
                .map(flow_label)
                .unwrap_or_else(|| {
                    route
                        .path
                        .file_name()
                        .map(|name| name.to_string_lossy().into_owned())
                        .unwrap_or_else(|| "flow".to_owned())
                });
            return Some(SelectedFlow {
                repo: route.repo.clone(),
                flow: route.flow.clone(),
                path: route.path.clone(),
                name,
            });
        }
        if self.screen == Some(Screen::RepoFlows) {
            let repo = self.selected_repo.clone()?;
            let view = self.screens.repo_flows_for_probe()?;
            let path = view.read(cx).selected_flow()?.to_path_buf();
            let name = self
                .snapshot
                .repo(&repo)
                .and_then(|repo| repo.flows.iter().find(|flow| flow.path == path))
                .map(flow_label)
                .unwrap_or_else(|| {
                    path.file_name()
                        .map(|name| name.to_string_lossy().into_owned())
                        .unwrap_or_else(|| "flow".to_owned())
                });
            return Some(SelectedFlow {
                repo,
                flow: self
                    .snapshot
                    .repo(&self.selected_repo.clone()?)
                    .and_then(|repo| repo.flows.iter().find(|flow| flow.path == path))
                    .and_then(FlowView::flow_ref),
                path,
                name,
            });
        }
        None
    }

    /// The selected file: the Changes desk's file or the Documents reader's
    /// active document.
    fn selected_file(&self, cx: &App) -> Option<SelectedFile> {
        if self.section != Section::Runs {
            return None;
        }
        let key = self.selected_run.as_ref()?;
        match self.screen {
            Some(Screen::Changes) => {
                let path = self.view_state.selected_file(key)?;
                let label = Path::new(path)
                    .file_name()
                    .map(|name| name.to_string_lossy().into_owned())
                    .unwrap_or_else(|| path.to_owned());
                Some(SelectedFile {
                    label,
                    path: path.to_owned(),
                    directory: None,
                })
            }
            Some(Screen::Documents) => {
                let relative = self.screens.active_document(cx)?;
                let run = self.snapshot.find(key)?;
                let absolute = run.dir.join(&relative);
                Some(SelectedFile {
                    label: relative
                        .file_name()
                        .map(|name| name.to_string_lossy().into_owned())
                        .unwrap_or_else(|| relative.display().to_string()),
                    path: absolute.display().to_string(),
                    directory: absolute.parent().map(Path::to_path_buf),
                })
            }
            _ => None,
        }
    }

    /// The run verbs for `key`, primary first, using the one action plan the
    /// run head and menu use. A refused verb stays listed with its reason.
    fn run_actions(&self, key: &RunKey, cx: &App, group: &'static str) -> Vec<PaletteItem> {
        let Some(run) = self.snapshot.find(key) else {
            return Vec::new();
        };
        let host_run = self.host_snapshot.run(&run.dir);
        let phase = host_run.map(|host_run| host_run.phase);
        let busy = self.repo_busy_for(run);
        let plan = actions::plan_with_busy(run, phase, self.run_elsewhere(run), busy.as_ref());
        let title = run_title(run);
        let mut items = Vec::new();

        if let Some(primary) = plan.primary {
            let triage_blocked = matches!(primary, Primary::Start) && self.triage_blocks_start(cx);
            let blocked = plan.primary_blocked() || triage_blocked;
            let reason = plan
                .repo_busy
                .clone()
                .filter(|_| plan.primary_blocked())
                .or_else(|| {
                    triage_blocked
                        .then(|| "Save or discard the triage brief before starting.".to_owned())
                })
                .or_else(|| plan.primary_reason.map(str::to_owned));
            let mut item = PaletteItem::new(
                group,
                primary.menu_word(),
                title.clone(),
                PaletteAction::Primary {
                    run: key.clone(),
                    issue: run.dir.clone(),
                    primary,
                },
            );
            if blocked {
                item = item.disabled(
                    reason.unwrap_or_else(|| "The run cannot start right now.".to_owned()),
                );
            }
            items.push(item);
        }

        if let Some(pause) = plan.pause {
            let mut item = PaletteItem::new(
                group,
                "Pause the run",
                title.clone(),
                PaletteAction::Pause {
                    issue: run.dir.clone(),
                },
            );
            if !pause.enabled {
                item = item.disabled(
                    pause
                        .reason
                        .unwrap_or("The run cannot be paused right now."),
                );
            }
            items.push(item);
        }

        if run.is_held() {
            let mut item = PaletteItem::new(
                group,
                "Approve result",
                format!("{title} · opens the shared confirmation"),
                PaletteAction::ApproveResult { key: key.clone() },
            );
            if let Some(reason) = &plan.repo_busy {
                item = item.disabled(reason.clone());
            }
            items.push(item);
        }

        if let Some(abandon) = plan.abandon {
            let mut item = PaletteItem::new(
                group,
                "Abandon the run",
                title.clone(),
                PaletteAction::AbandonRun {
                    key: key.clone(),
                    issue: run.dir.clone(),
                },
            )
            .destructive();
            if !abandon.enabled {
                item = item.disabled(
                    abandon
                        .reason
                        .unwrap_or("The run cannot be abandoned right now."),
                );
            }
            items.push(item);
        }

        if run.status == RunState::Abandoned {
            let stopping = host_run.is_some_and(|host| {
                matches!(
                    host.phase,
                    crate::host::Phase::Starting
                        | crate::host::Phase::Running
                        | crate::host::Phase::Pausing
                        | crate::host::Phase::Finishing
                )
            });
            let mut item = PaletteItem::new(
                group,
                "Delete the run",
                format!("{title} · removes the issue folder, worktrees and branches"),
                PaletteAction::DeleteRun { key: key.clone() },
            )
            .destructive();
            if stopping {
                item = item.disabled("The run is still stopping.");
            }
            items.push(item);
        }

        let moving = run.status == RunState::Running
            || phase.is_some_and(|phase| {
                matches!(
                    phase,
                    crate::host::Phase::Starting
                        | crate::host::Phase::Running
                        | crate::host::Phase::Pausing
                        | crate::host::Phase::Finishing
                )
            });
        let can_archive = run.archived || !moving;
        let mut item = PaletteItem::new(
            group,
            if run.archived {
                "Restore the run"
            } else {
                "Archive the run"
            },
            title.clone(),
            PaletteAction::ArchiveRun {
                issue: run.dir.clone(),
                archived: !run.archived,
            },
        );
        if !can_archive {
            item = item.disabled("Pause the run before archiving.");
        }
        items.push(item);

        if crate::explain::state_eligible(run, host_run).is_ok() {
            let mut item = PaletteItem::new(
                group,
                "Explain this failure",
                title.clone(),
                PaletteAction::Explain { key: key.clone() },
            );
            if let Err(reason) = self.explain_trigger_state(run, host_run) {
                item = item.disabled(reason.to_owned());
            }
            items.push(item);
        }

        items.push(PaletteItem::new(
            group,
            "Open the run folder",
            title.clone(),
            PaletteAction::OpenRunFolder {
                dir: run.dir.clone(),
            },
        ));
        items.push(PaletteItem::new(
            group,
            "Copy run id",
            run.key.id.clone(),
            PaletteAction::CopyRunId {
                id: run.key.id.clone(),
            },
        ));
        items
    }

    fn flow_actions(&self, flow: &SelectedFlow, group: &'static str) -> Vec<PaletteItem> {
        let mut items = Vec::new();
        items.push(PaletteItem::new(
            group,
            "Open in flow editor",
            format!("{} · {}", repo_label(&flow.repo), flow.name),
            PaletteAction::OpenFlow {
                repo: flow.repo.clone(),
                flow: flow.flow.clone(),
                path: flow.path.clone(),
            },
        ));
        items.push(PaletteItem::new(
            group,
            "Copy flow path",
            flow.path.display().to_string(),
            PaletteAction::CopyFilePath {
                path: flow.path.display().to_string(),
            },
        ));
        if self.screen == Some(Screen::Workflow) {
            items.push(PaletteItem::new(
                group,
                "Back to flows",
                format!("{} · leave the flow editor", repo_label(&flow.repo)),
                PaletteAction::BackToFlows,
            ));
        }
        items
    }

    fn file_actions(&self, file: &SelectedFile, group: &'static str) -> Vec<PaletteItem> {
        let mut items = vec![PaletteItem::new(
            group,
            "Copy file path",
            format!("{} · {}", file.label, file.path),
            PaletteAction::CopyFilePath {
                path: file.path.clone(),
            },
        )];
        if let Some(dir) = &file.directory {
            items.push(PaletteItem::new(
                group,
                "Open the file's folder",
                dir.display().to_string(),
                PaletteAction::OpenDirectory { dir: dir.clone() },
            ));
        }
        items
    }

    /// Every row for the command palette, grouped in the approved order: runs,
    /// repositories, flows, sections, actions.
    fn command_palette_items(&self, cx: &App) -> Vec<PaletteItem> {
        let mut items = Vec::new();

        let mut runs: Vec<&Run> = self.active_runs().collect();
        runs.sort_by(|left, right| {
            let rank = |run: &Run| if run.column.is_attention() { 0 } else { 1 };
            rank(left).cmp(&rank(right)).then_with(|| {
                run_title(left)
                    .to_lowercase()
                    .cmp(&run_title(right).to_lowercase())
            })
        });
        for run in runs {
            items.push(PaletteItem::new(
                "Runs",
                run_title(run),
                run_search_detail(run),
                PaletteAction::OpenRun(run.key.clone()),
            ));
        }

        let mut repos: Vec<&crate::store::RepoView> = self.active_repos().collect();
        repos.sort_by_key(|repo| {
            self.settings
                .repos
                .iter()
                .position(|path| *path == repo.path)
                .unwrap_or(usize::MAX)
        });
        for repo in repos {
            items.push(PaletteItem::new(
                "Repositories",
                repo.name.clone(),
                crate::store::display_path(&repo.path),
                PaletteAction::OpenRepo(repo.path.clone()),
            ));
        }

        for repo in self.active_repos() {
            for flow in &repo.flows {
                items.push(PaletteItem::new(
                    "Flows",
                    flow_label(flow),
                    format!("{} · {}", repo.name, flow.path.display()),
                    PaletteAction::OpenFlow {
                        repo: repo.path.clone(),
                        flow: flow.flow_ref(),
                        path: flow.path.clone(),
                    },
                ));
            }
        }

        for section in [Section::Runs, Section::Repos, Section::Settings] {
            items.push(
                PaletteItem::new(
                    "Sections",
                    section.label(),
                    format!("Open the {} section", section.label()),
                    PaletteAction::OpenSection(section),
                )
                .shortcut(section.shortcut()),
            );
        }

        let target = self.new_run_target();
        let mut new_run = PaletteItem::new(
            "Actions",
            "New run",
            "Create a run from a request",
            PaletteAction::NewRun {
                target: target.clone().unwrap_or_default(),
            },
        );
        if target.is_none() {
            new_run = new_run.disabled("Add a repository first.");
        }
        items.push(new_run);
        items.push(PaletteItem::new(
            "Actions",
            "Add repository",
            "Open the Add repository page",
            PaletteAction::AddRepository,
        ));
        items.push(PaletteItem::new(
            "Actions",
            "Refresh repositories",
            "Scan every configured repository now",
            PaletteAction::Refresh,
        ));
        items.push(
            PaletteItem::new(
                "Actions",
                "Keyboard shortcuts",
                "Show the keyboard-reference sheet",
                PaletteAction::ShowShortcuts,
            )
            .shortcut("Ctrl+/"),
        );

        if let Some(key) = self.selected_run() {
            items.extend(self.run_actions(&key, cx, "Actions"));
        }
        if let Some(flow) = self.selected_flow(cx) {
            items.extend(self.flow_actions(&flow, "Actions"));
        }
        if let Some(file) = self.selected_file(cx) {
            items.extend(self.file_actions(&file, "Actions"));
        }
        items
    }

    /// Every row for the contextual action panel: only the selected run, flow
    /// and file verbs, primary first inside each group.
    fn context_actions(&self, cx: &App) -> Vec<PaletteItem> {
        let mut items = Vec::new();
        if let Some(key) = self.selected_run() {
            items.extend(self.run_actions(&key, cx, "Run"));
        }
        if let Some(flow) = self.selected_flow(cx) {
            items.extend(self.flow_actions(&flow, "Flow"));
        }
        if let Some(file) = self.selected_file(cx) {
            items.extend(self.file_actions(&file, "File"));
        }
        items
    }

    fn all_palette_items(&self, cx: &App) -> Vec<PaletteItem> {
        match self.palette.mode {
            PaletteMode::Command => self.command_palette_items(cx),
            PaletteMode::Actions => self.context_actions(cx),
        }
    }

    fn filtered_palette_items(&self, cx: &App) -> Vec<PaletteItem> {
        self.all_palette_items(cx)
            .into_iter()
            .filter(|item| search::matches(&item.search_text(), &self.palette.query))
            .collect()
    }

    /// The overlay's state, for the palette probe.
    #[doc(hidden)]
    pub fn palette_open_for_probe(&self) -> bool {
        self.palette.open
    }

    /// Whether the overlay is the contextual action panel (not the global
    /// palette), for the palette probe.
    #[doc(hidden)]
    pub fn palette_actions_mode_for_probe(&self) -> bool {
        self.palette.mode == PaletteMode::Actions
    }

    /// The current filter query of the overlay, for the palette probe.
    #[doc(hidden)]
    pub fn palette_query_for_probe(&self) -> &str {
        &self.palette.query
    }

    /// The labels of the visible rows, in draw order, for the palette probe —
    /// the same list the keyboard cursor walks.
    #[doc(hidden)]
    pub fn palette_items_for_probe(&self, cx: &App) -> Vec<String> {
        self.filtered_palette_items(cx)
            .into_iter()
            .map(|item| item.label)
            .collect()
    }

    /// The enabled flags of the visible rows, for the palette probe.
    #[doc(hidden)]
    pub fn palette_enabled_for_probe(&self, cx: &App) -> Vec<bool> {
        self.filtered_palette_items(cx)
            .into_iter()
            .map(|item| item.enabled)
            .collect()
    }

    /// The destructive flags of the visible rows, for the action panel probe.
    #[doc(hidden)]
    pub fn palette_destructive_for_probe(&self, cx: &App) -> Vec<bool> {
        self.filtered_palette_items(cx)
            .into_iter()
            .map(|item| item.destructive)
            .collect()
    }

    /// The cursor's row index, for the palette probe.
    #[doc(hidden)]
    pub fn palette_cursor_for_probe(&self) -> usize {
        self.palette.cursor
    }

    /// Whether a destructive confirmation is waiting, for the palette probe.
    #[doc(hidden)]
    pub fn palette_confirm_for_probe(&self) -> bool {
        self.palette.confirm.is_some()
    }

    /// The confirmation's safe-default Cancel focus handle, for the probe.
    #[doc(hidden)]
    pub fn palette_confirm_cancel_focus_handle(&self) -> FocusHandle {
        self.palette.confirm_cancel_focus.clone()
    }

    /// Open the palette in one mode directly, for probes that do not bind
    /// keys.
    #[doc(hidden)]
    pub fn open_palette_for_probe(
        &mut self,
        actions: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.open_palette(
            if actions {
                PaletteMode::Actions
            } else {
                PaletteMode::Command
            },
            window,
            cx,
        );
    }

    // ---- rendering ---------------------------------------------------------

    /// The palette overlay, when it is open.
    pub(crate) fn render_palette(
        &self,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> Option<AnyElement> {
        if !self.palette.open {
            return None;
        }
        let items = self.filtered_palette_items(cx);
        let count = items.len();
        let cursor = self.palette.cursor.min(count.saturating_sub(1));
        let title = match self.palette.mode {
            PaletteMode::Command => "Command palette",
            PaletteMode::Actions => "Actions",
        };
        let field_box = field::boxed(
            "flow-palette-field",
            &self.palette.focus,
            window,
            px(theme::scaled(38.)),
        )
        .w_full()
        .child(icon(
            "icons/icon-search.svg",
            px(theme::icon_small()),
            theme::text_muted(),
        ))
        .child(
            field::input(&self.palette.input)
                .cleanable(true)
                .aria_label(title),
        )
        .child(field::kbd("Esc"));

        let mut list = div()
            .id("flow-palette-list")
            .debug_selector(|| "flow-palette-list".into())
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .track_scroll(&self.palette.scroll)
            .py(px(6.));
        if items.is_empty() {
            let message = if self.palette.mode == PaletteMode::Actions
                && self.context_actions(cx).is_empty()
            {
                "Nothing selected. Open a run, flow or file first."
            } else {
                "No matches."
            };
            list = list.child(
                div()
                    .id("flow-palette-empty")
                    .debug_selector(|| "flow-palette-empty".into())
                    .role(Role::Status)
                    .aria_label(message)
                    .test_support()
                    .px(px(14.))
                    .py(px(14.))
                    .text_size(px(theme::font_body()))
                    .text_color(theme::text_muted())
                    .child(message),
            );
        } else {
            let mut previous_group = "";
            for (index, item) in items.into_iter().enumerate() {
                let enabled = item.enabled;
                let selected = index == cursor;
                let label = item.accessible_label();
                let mut wrapper = div()
                    .debug_selector(move || format!("flow-palette-row-{index}"))
                    .flex()
                    .flex_col();
                if item.group != previous_group {
                    previous_group = item.group;
                    wrapper = wrapper.child(
                        div()
                            .debug_selector(move || format!("flow-palette-group-{index}"))
                            .px(px(12.))
                            .pt(px(8.))
                            .pb(px(3.))
                            .text_size(px(theme::font_micro()))
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .text_color(theme::text_muted())
                            .child(item.group),
                    );
                }
                let mut row = div()
                    .id(SharedString::from(format!("flow-palette-item-{index}")))
                    .debug_selector(move || format!("flow-palette-item-{index}"))
                    .role(Role::MenuItem)
                    .aria_label(label)
                    .aria_selected(selected)
                    .test_support()
                    .mx(px(6.))
                    .px(px(8.))
                    .py(px(7.))
                    .rounded(px(6.))
                    .flex()
                    .flex_col()
                    .gap(px(1.))
                    .when(selected, |row| row.bg(theme::accent_soft()))
                    .when(item.enabled, |row| {
                        row.cursor_pointer()
                            .hover(|style| style.bg(theme::raised()))
                    })
                    .on_click(cx.listener(move |this, _, window, cx| {
                        if !enabled {
                            return;
                        }
                        let items = this.filtered_palette_items(cx);
                        if let Some(row) = items.get(index).cloned()
                            && row.enabled
                        {
                            this.activate_item(row, window, cx);
                        }
                    }));
                if !item.enabled {
                    row = row.opacity(0.55);
                    if let Some(reason) = item.reason.clone() {
                        row = row.aria_description(reason);
                    }
                }
                let label_color = if item.destructive {
                    theme::DANGER
                } else if item.enabled {
                    theme::text()
                } else {
                    theme::text_dim()
                };
                row = row.child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(8.))
                        .min_w_0()
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .text_size(px(theme::font_control()))
                                .font_weight(gpui::FontWeight::MEDIUM)
                                .text_color(label_color)
                                .child(item.label.clone()),
                        )
                        .when(item.destructive, |line| {
                            line.child(
                                div()
                                    .flex_shrink_0()
                                    .text_size(px(theme::font_micro()))
                                    .text_color(theme::DANGER)
                                    .child("destructive"),
                            )
                        })
                        .when_some(item.shortcut, |line, shortcut| {
                            line.child(
                                div()
                                    .flex_shrink_0()
                                    .font_family(theme::code_font())
                                    .text_size(px(theme::font_micro()))
                                    .text_color(theme::text_muted())
                                    .child(shortcut),
                            )
                        }),
                );
                let detail = if let Some(reason) = &item.reason {
                    format!("{} — disabled: {reason}", item.detail)
                } else {
                    item.detail.clone()
                };
                row = row.child(
                    div()
                        .min_w_0()
                        .truncate()
                        .text_size(px(theme::font_micro()))
                        .text_color(if item.enabled {
                            theme::text_muted()
                        } else {
                            theme::text_dim()
                        })
                        .child(detail),
                );
                wrapper = wrapper.child(row.a11y_disabled(!item.enabled));
                list = list.child(wrapper);
            }
        }

        let footer = match self.palette.mode {
            PaletteMode::Command => "Type to filter · ↑↓ move · Enter run · Esc close",
            PaletteMode::Actions => {
                "Actions for the selected run, flow or file · ↑↓ move · Enter run · Esc close"
            }
        };
        let card = shell::dialog_card()
            .id("flow-palette")
            .debug_selector(|| "flow-palette".into())
            .role(Role::Dialog)
            .aria_label(title)
            .test_support()
            .occlude()
            .w(px(theme::scaled(680.)))
            .max_w(relative(1.))
            .h(px(theme::scaled(520.)))
            .max_h(relative(1.))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(
                div()
                    .flex_shrink_0()
                    .flex()
                    .flex_col()
                    .gap(px(6.))
                    .px(px(12.))
                    .pt(px(12.))
                    .pb(px(10.))
                    .border_b_1()
                    .border_color(theme::hairline())
                    .child(
                        div()
                            .px(px(4.))
                            .text_size(px(theme::font_micro()))
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .text_color(theme::text_muted())
                            .child(title),
                    )
                    .child(field_box),
            )
            .child(list)
            .child(
                div()
                    .flex_shrink_0()
                    .px(px(14.))
                    .py(px(8.))
                    .border_t_1()
                    .border_color(theme::hairline())
                    .text_size(px(theme::font_micro()))
                    .text_color(theme::text_muted())
                    .child(footer),
            );

        Some(
            div()
                .id("flow-palette-overlay")
                .debug_selector(|| "flow-palette-overlay".into())
                .absolute()
                .inset_0()
                .occlude()
                .bg(theme::SCRIM)
                .flex()
                .items_start()
                .justify_center()
                .pt(px(theme::scaled(88.)))
                .px_4()
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(|this, _, window, cx| this.close_palette(window, cx)),
                )
                .capture_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                    this.handle_palette_key(event, window, cx);
                }))
                .child(card)
                .into_any_element(),
        )
    }

    /// The destructive confirmation card, when one is waiting.
    pub(crate) fn render_palette_confirm(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let confirm = self.palette.confirm.as_ref()?;
        let (title, body, verb) = match confirm {
            PaletteConfirm::Abandon { key, .. } => (
                "Abandon this run?",
                format!(
                    "Abandon `{}` at its next step boundary. The record keeps status: abandoned \
                     and the work is not removed.",
                    key.id
                ),
                "Abandon run",
            ),
            PaletteConfirm::Delete { key } => (
                "Delete this run?",
                format!(
                    "Delete `{}` and its issue folder, worktrees and task branches. This cannot \
                     be undone.",
                    key.id
                ),
                "Delete run",
            ),
        };
        let cancel = div()
            .id("flow-palette-confirm-cancel")
            .debug_selector(|| "flow-palette-confirm-cancel".into())
            .a11y_button("Cancel")
            .test_support()
            .track_focus(&self.palette.confirm_cancel_focus)
            .tab_index(0)
            .cursor_pointer()
            .h(px(theme::scaled(30.)))
            .px(px(12.))
            .rounded(px(6.))
            .border_1()
            .border_color(theme::line_strong())
            .flex()
            .items_center()
            .text_size(px(theme::font_control()))
            .text_color(theme::text())
            .hover(|style| style.bg(theme::raised()))
            .focus_visible(|style| style.bg(theme::raised()))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(cx.listener(|this, _, window, cx| {
                this.cancel_palette_confirm(window, cx);
            }))
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                if matches!(event.keystroke.key.as_str(), "enter" | "space" | " ") {
                    this.cancel_palette_confirm(window, cx);
                    cx.stop_propagation();
                }
            }))
            .child("Cancel");
        let go = div()
            .id("flow-palette-confirm-go")
            .debug_selector(|| "flow-palette-confirm-go".into())
            .a11y_button(verb)
            .test_support()
            .tab_index(0)
            .cursor_pointer()
            .h(px(theme::scaled(30.)))
            .px(px(12.))
            .rounded(px(6.))
            .bg(theme::DANGER)
            .flex()
            .items_center()
            .text_size(px(theme::font_control()))
            .text_color(theme::on_accent())
            .hover(|style| style.opacity(0.9))
            .focus_visible(|style| style.bg(theme::DANGER))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(cx.listener(|this, _, window, cx| {
                this.confirm_palette_action(window, cx);
            }))
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                if matches!(event.keystroke.key.as_str(), "enter" | "space" | " ") {
                    this.confirm_palette_action(window, cx);
                    cx.stop_propagation();
                }
            }))
            .child(verb);

        let card = shell::dialog_card()
            .id("flow-palette-confirm-card")
            .debug_selector(|| "flow-palette-confirm".into())
            .role(Role::Dialog)
            .aria_label(title)
            .test_support()
            .occlude()
            .w(px(theme::scaled(460.)))
            .max_w(relative(1.))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .child(
                div()
                    .px(px(16.))
                    .pt(px(14.))
                    .text_size(px(theme::font_name()))
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .text_color(theme::text())
                    .child(title),
            )
            .child(
                div()
                    .px(px(16.))
                    .pt(px(6.))
                    .pb(px(14.))
                    .text_size(px(theme::font_body()))
                    .line_height(relative(1.45))
                    .text_color(theme::text_dim())
                    .child(body),
            )
            .child(
                div()
                    .flex()
                    .justify_end()
                    .gap(px(8.))
                    .px(px(16.))
                    .py(px(12.))
                    .border_t_1()
                    .border_color(theme::hairline())
                    .child(cancel)
                    .child(go),
            );
        Some(
            div()
                .id("flow-palette-confirm-overlay")
                .debug_selector(|| "flow-palette-confirm-overlay".into())
                .absolute()
                .inset_0()
                .occlude()
                .bg(theme::SCRIM)
                .flex()
                .items_center()
                .justify_center()
                .p_4()
                .capture_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                    if event.keystroke.key == "escape" {
                        this.cancel_palette_confirm(window, cx);
                        cx.stop_propagation();
                    }
                }))
                .child(card)
                .into_any_element(),
        )
    }
}
