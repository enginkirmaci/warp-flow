//! The run's screens: one file each, opened from the run's three tabs.
//!
//! The board and the run screen belong to the window (`ui::window`, `ui::run`)
//! because they render straight from the scan it holds. These four are their
//! own entities instead: each loads what it shows on the background executor,
//! owns its state and focus, and takes the two things this module defines —
//! [`ScreenRun`], which tells it which run it shows, and [`write_artifact`],
//! the only way any of them writes a run's files.
//!
//! The engine owns the issue folder while it drives a run, so a screen that
//! writes asks [`edit_permission`] first: a refused edit names the running
//! engine instead of racing a step.

use std::fs;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use gpui::prelude::*;
use gpui::{
    AnyElement, App, Context, Entity, IntoElement, Pixels, Point, ScrollHandle, SharedString,
    WeakEntity, div, px,
};

use crate::host::Host;
use crate::store;
use crate::theme;
use crate::ui::view_state::RunTab;
use crate::ui::window::FlowApp;

pub mod changes;
pub mod documents;
pub mod settings;
pub mod workflow;

pub use changes::ChangesScreen;
pub use documents::DocumentsScreen;
pub use settings::{SettingsGroup, SettingsScreen};
pub use workflow::WorkflowScreen;

/// One screen a run opens into. The board is what you get with no run open, so
/// it is not a variant here.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Screen {
    /// The run's own screen: the workspace and its Steps/Workflow rail.
    Run,
    /// The Changes desk: its task rail, review bar and selected files' diffs.
    Changes,
    /// The issue folder's real documents: reader first, owner files editable.
    Documents,
    /// The repository's workflow template editor.
    Workflow,
    /// This app's settings.
    Settings,
}

impl RunTab {
    /// The screen this tab renders in the detail pane.
    pub fn screen(self) -> Screen {
        match self {
            Self::Run => Screen::Run,
            Self::Changes => Screen::Changes,
            Self::Documents => Screen::Documents,
        }
    }

    /// The run tab for `screen`, when it is one of the run's three.
    pub fn from_screen(screen: Screen) -> Option<Self> {
        match screen {
            Screen::Run => Some(Self::Run),
            Screen::Changes => Some(Self::Changes),
            Screen::Documents => Some(Self::Documents),
            Screen::Workflow | Screen::Settings => None,
        }
    }
}

/// One run, as a screen sees it: the scan's reading of the issue folder plus
/// whether an engine is driving it right now.
///
/// The `Run` is the scan's, not a fresh read: opening a screen must not scan,
/// and the window refreshes this on every changed poll.
#[derive(Clone)]
pub struct ScreenRun {
    /// The board's reading of the issue folder (its `dir` is the folder).
    pub run: Arc<store::Run>,
    /// The repository root the run belongs to.
    pub repo: PathBuf,
    /// Whether this window's engine is driving the run.
    pub driving: bool,
    /// Whether the screen may only read. A run's screens read the scan's
    /// record; the template is edited in Repos › Workflow, so a running run
    /// never reads a file that changes under it.
    pub read_only: bool,
}

impl ScreenRun {
    /// The issue folder.
    pub fn issue(&self) -> &Path {
        &self.run.dir
    }

    /// The run's title, for a screen's head.
    pub fn title(&self) -> &str {
        &self.run.title
    }
}

/// The repository the Repos section's tab edits. It carries no run on purpose:
/// the workflow template belongs to the repository, so a repository with no
/// runs still has it in reach.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ScreenRepo {
    /// The repository root.
    pub repo: PathBuf,
    /// Whether this window's engine is driving a run of it right now.
    pub driving: bool,
}

/// The four screen entities, held by the window and told which run they show.
pub struct Screens {
    documents: Entity<DocumentsScreen>,
    /// The Documents reader's scroll position, shared with the window's
    /// history snapshot so Back restores it.
    documents_scroll: ScrollHandle,
    changes: Entity<ChangesScreen>,
    workflow: Entity<WorkflowScreen>,
    settings: Entity<SettingsScreen>,
}

impl Screens {
    /// Build every screen over the app's host and settings.
    ///
    /// `window` is the frame that owns them. A probe that builds the screens
    /// without a window passes `None`.
    pub fn new(
        host: Arc<Host>,
        settings: store::Settings,
        window: Option<WeakEntity<FlowApp>>,
        cx: &mut App,
    ) -> Self {
        let documents_scroll = ScrollHandle::new();
        let documents = cx.new(|cx| {
            DocumentsScreen::new_in_window(
                Arc::clone(&host),
                window.clone(),
                documents_scroll.clone(),
                cx,
            )
        });
        Self {
            documents,
            documents_scroll,
            changes: cx.new(|cx| ChangesScreen::new(Arc::clone(&host), window, cx)),
            workflow: cx.new(WorkflowScreen::new),
            settings: cx.new(|cx| SettingsScreen::new(settings, cx)),
        }
    }

    /// Hand the settings screen its group: the section's list selects one, and
    /// the detail shows it.
    pub fn show_settings(&mut self, group: SettingsGroup, cx: &mut App) {
        self.settings
            .update(cx, |view, cx| view.show_group(group, cx));
    }

    /// The documents screen, for a probe that reads the run's documents.
    #[doc(hidden)]
    pub fn documents_for_probe(&self) -> Entity<DocumentsScreen> {
        self.documents.clone()
    }

    /// The Changes screen, for a probe that drives its task/file selection.
    #[doc(hidden)]
    pub fn changes_for_probe(&self) -> Entity<ChangesScreen> {
        self.changes.clone()
    }

    /// Open one document in the Documents screen.
    ///
    /// The window asks for this when a control names a file; the screen keeps
    /// the request until its folder read has the tab, so an in-flight load
    /// does not drop it.
    pub fn reveal_document(&mut self, path: PathBuf, cx: &mut App) {
        self.documents.update(cx, |view, cx| view.reveal(path, cx));
    }

    /// The active document in the Documents screen, for selection history.
    pub(crate) fn active_document(&self, cx: &App) -> Option<PathBuf> {
        self.documents
            .read(cx)
            .active_document_for_probe()
            .map(PathBuf::from)
    }

    /// The Documents reader's scroll offset, for the history snapshot.
    pub(crate) fn documents_scroll(&self) -> Point<Pixels> {
        self.documents_scroll.offset()
    }

    /// Restore the Documents reader's scroll offset from a history snapshot.
    ///
    /// The shared handle carries the offset for the screen's next frame, and
    /// the screen remembers it until the restored document has laid out: the
    /// read-only renderer reports its height one frame behind, so an offset
    /// applied before then would be clamped to the top.
    pub(crate) fn restore_documents_scroll(&mut self, offset: Point<Pixels>, cx: &mut App) {
        self.documents_scroll.set_offset(offset);
        self.documents
            .update(cx, |view, cx| view.queue_scroll_restore(offset, cx));
    }

    /// Point `screen` — the repository's editor — at `repo`.
    ///
    /// The repository detail is a window a person edits, so it never needs a
    /// run: a repository with no runs, or one whose runs are all landed, still
    /// has a template to revise.
    pub fn show_repo(&mut self, screen: Screen, repo: ScreenRepo, cx: &mut App) {
        if screen == Screen::Workflow {
            self.workflow
                .update(cx, |view, cx| view.show_repository(repo.repo, cx));
        }
    }

    /// Show Changes with the run's stored task/file selection.
    pub fn show_changes(
        &mut self,
        run: ScreenRun,
        task: Option<u32>,
        file: Option<String>,
        cx: &mut App,
    ) {
        self.changes
            .update(cx, |view, cx| view.show_with_selection(run, task, file, cx));
    }

    /// Point the Documents reader at `run` and the selected document. Only the
    /// screen being shown is refreshed; the others catch up when they open.
    pub fn show_documents(
        &mut self,
        run: ScreenRun,
        selected_document: Option<PathBuf>,
        cx: &mut App,
    ) {
        self.documents.update(cx, |view, cx| {
            view.show_selected(run, selected_document, cx);
        });
    }

    /// Point the Settings screen at the open run. Settings are the window's;
    /// the run only refreshes the door state the screen reads.
    pub fn show_settings_run(&mut self, run: ScreenRun, cx: &mut App) {
        self.settings.update(cx, |view, cx| view.show(run, cx));
    }

    /// Tell the Changes desk its result-gate answer was sent, so the bar does
    /// not offer the same answered question again before the next scan.
    pub(crate) fn note_gate_answered(&mut self, question: PathBuf, cx: &mut App) {
        self.changes
            .update(cx, |view, cx| view.note_gate_answered(question, cx));
    }

    /// Tell the Changes desk the held approval was sent, for the same wait.
    pub(crate) fn note_held_approved(&mut self, cx: &mut App) {
        self.changes
            .update(cx, |view, cx| view.note_held_approved(cx));
    }

    /// The confirmation the Changes desk asked the window to open, once.
    pub(crate) fn take_pending_review_modal(
        &mut self,
        cx: &mut App,
    ) -> Option<crate::ui::review_modal::ReviewModalRequest> {
        self.changes.update(cx, |view, _| view.take_pending_modal())
    }

    /// Render `screen` as the main area's content. `Screen::Run` is the
    /// window's own, so it renders the placeholder here and never in practice.
    pub fn render(&self, screen: Screen) -> AnyElement {
        match screen {
            Screen::Run => placeholder("run"),
            Screen::Changes => self.changes.clone().into_any_element(),
            Screen::Documents => self.documents.clone().into_any_element(),
            Screen::Workflow => self.workflow.clone().into_any_element(),
            Screen::Settings => self.settings.clone().into_any_element(),
        }
    }
}

/// A screen that has nothing to draw yet: one quiet line and its selector, so
/// a probe can see the routing is right before a screen exists.
pub(crate) fn placeholder(key: &'static str) -> AnyElement {
    div()
        .id(SharedString::from(format!("flow-screen-{key}")))
        .debug_selector(move || format!("flow-screen-{key}"))
        .role(gpui::Role::Status)
        .flex()
        .flex_1()
        .items_center()
        .justify_center()
        .p(px(24.))
        .text_size(px(theme::font_sub()))
        .text_color(theme::text_muted())
        .child("Nothing here yet.")
        .into_any_element()
}

/// Whether the app may write `run`'s files right now.
///
/// The engine owns the issue folder while it drives a run: a write then races
/// the step that is reading or rewriting the same artifact. That includes a
/// record that says `running` while this window's host is not driving it — a
/// CLI or another process owns that run. A paused, blocked or terminal record
/// with nothing driving means the person is the only writer, which is exactly
/// when an edit is safe.
pub fn edit_permission(host: &Host, run: &store::Run) -> Result<(), String> {
    if let Some(phase) = host.phase(&run.dir).filter(|phase| phase.is_driving()) {
        return Err(format!(
            "Warp Flow is driving this run (`{phase}`); wait until it stops at a step boundary."
        ));
    }
    if run.status.is_running() {
        return Err(
            "The engine owns this issue folder while the run is running; wait until it stops at a step boundary."
                .to_owned(),
        );
    }
    Ok(())
}

/// The one way a screen writes a run's file: atomically, next to the target,
/// and only when [`edit_permission`] allows it.
///
/// A temp file in the same folder plus a rename means a reader never sees half
/// an artifact — the engine may pick these up at its next step boundary and the
/// scan reads them twice a second.
pub fn write_artifact(
    host: &Host,
    run: &store::Run,
    path: &Path,
    text: &str,
) -> Result<(), String> {
    edit_permission(host, run)?;
    write_atomic_raw(path, text)
}

/// Write `text` to `path` through [`write_atomic_bytes`], the one writer this
/// and the New run form share, so a screen and the form cannot disagree about
/// how a file appears.
pub(crate) fn write_atomic_raw(path: &Path, text: &str) -> Result<(), String> {
    write_atomic_bytes(path, text.as_bytes())
}

/// Write `bytes` to `path` through a temporary file in the same folder and a
/// rename.
///
/// This is the one writer a screen and the New run form share: [`write_atomic_raw`]
/// hands it an artifact's text, the form an attachment's bytes. The parent
/// folder is created when it is missing — a repository's `.flow/` does not
/// exist until the first save — and the rename means a reader never sees half
/// a file.
pub(crate) fn write_atomic_bytes(path: &Path, bytes: &[u8]) -> Result<(), String> {
    if let Some(parent) = path
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
    {
        fs::create_dir_all(parent)
            .map_err(|error| format!("could not create {}: {error}", parent.display()))?;
    }
    let name = path
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| "artifact".to_owned());
    let temp = path.with_file_name(format!(".{name}.tmp-warp-flow"));
    let mut file = fs::File::create(&temp)
        .map_err(|error| format!("could not write {}: {error}", temp.display()))?;
    file.write_all(bytes)
        .and_then(|_| file.sync_all())
        .map_err(|error| {
            let _ = fs::remove_file(&temp);
            format!("could not write {}: {error}", temp.display())
        })?;
    fs::rename(&temp, path).map_err(|error| {
        let _ = fs::remove_file(&temp);
        format!("could not replace {}: {error}", path.display())
    })
}

/// A screen's update context, so each screen's `show`/`on_*` signatures line up.
pub type ScreenCx<'a, T> = Context<'a, T>;
