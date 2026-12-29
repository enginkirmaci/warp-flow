//! The window: the family's one shell for this app — a 76 rail of sections, the
//! list pane, and the detail. Which list the pane holds is the section's: Runs
//! shows the repository scope list beside its board (or the open run), Repos
//! shows the repositories, Settings its groups. Each list owns its keyboard
//! cursor; there is no window-level arrow handler.
//!
//! Each surface lives in its own module and renders through `impl FlowApp`:
//! [`crate::ui::chrome`] (title bar and rail), [`crate::ui::repos`] (the
//! repositories list), [`crate::ui::runs`] (the runs list) and
//! [`crate::ui::detail`] (the run's head,
//! tabs and tab bodies). The run tab's own content is [`crate::ui::run`],
//! [`crate::ui::about`] is the About page the Settings section carries, and
//! [`crate::ui::new_run`] is the form that writes a new issue folder.

use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;

use std::cell::RefCell;

use gpui::prelude::*;
use gpui::{
    AnyElement, Bounds, Context, Entity, FocusHandle, Focusable, FontWeight, MouseButton,
    ScrollHandle, SharedString, Window, div, px, relative,
};
use gpui_kit::component::input::{InputEvent, InputState, TextareaState};
use warpui_kit_core::A11y as _;
use warpui_kit_core::list_nav::ListKey;
use warpui_kit_core::pane_nav::PaneNav;
use warpui_kit_core::shell;
use warpui_kit_core::text_menu::{self, TextMenuAnchor};
use warpui_kit_markdown::LiveEditorState;

use crate::app::{Launch, Quit, QuitOnDrop};
use crate::author_host::{AuthorRequest, AuthorSnapshot, AuthorStartError, Authoring};
use crate::door::SharedBoard;
use crate::host::{self, Host, HostSnapshot};
use crate::notify::{self, NoticeKind};
use crate::store::{
    self, FlowSource, FlowView, LastRunView, LastView, RunFilter, RunKey, RunState, Snapshot,
    StepState,
};
use crate::theme;
use crate::ui::history::History;
use crate::ui::repo_flows::RepoFlowsEvent;
use crate::ui::repos_add::{ReposAddEvent, ReposAddPage};
use crate::ui::run::run_rail;
use crate::ui::run::run_triage::TriagePendingAction;
use crate::ui::screens::settings::SettingsGroup;
use crate::ui::screens::{Screen, ScreenRepo, ScreenRun, Screens};
use crate::ui::view_state::{RunTab, ViewState};
use warp_flow_core::flows::FlowRef;
use warpui_kit_core::{controls, icon};

gpui::actions!(
    flow,
    [
        /// Pops the newest view from the Back stack; the title bar's Back
        /// button and `Alt+←` both answer to it.
        Back,
        /// Folds the list pane away, or brings it back: the act the title bar's
        /// toggle performs, and the one `Ctrl+\` promises.
        ToggleList,
        /// Shows the keyboard-reference sheet; `Ctrl+/` answers to it.
        ShowShortcuts,
        /// Focuses and selects the title-bar search field on Runs and Repos;
        /// `Ctrl/Cmd+K` answers to it.
        FocusSearch,
        /// Opens the Runs section; `Ctrl+1` answers to it.
        OpenRuns,
        /// Opens the Repos section; `Ctrl+2` answers to it.
        OpenRepos,
        /// Opens the Settings section; `Ctrl+3` answers to it.
        OpenSettings,
        /// Opens the global command palette; `Ctrl/Cmd+P` answers to it.
        OpenPalette,
        /// Opens the contextual action panel for the selected item;
        /// `Ctrl+Shift+A` answers to it.
        OpenActionPanel,
    ]
);

/// The run column's page step: a page key moves five rows.
pub(crate) const PAGE: usize = 5;

/// The rail's sections. Settings is pinned to its bottom, the two work sections
/// at its top.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Section {
    /// The Runs scope list, its board and the open run: the window a person
    /// watches.
    Runs,
    /// The repositories and the selected one's workflow template: the window a
    /// person edits.
    Repos,
    /// This app's own settings, and the About page at the end of its group
    /// list: the installed family, this build and the license.
    Settings,
}

impl Section {
    /// The work sections, in rail order. Settings is pinned to the foot and is
    /// rendered from its own item.
    pub const WORK: [Self; 2] = [Self::Runs, Self::Repos];

    /// A stable key for debug selectors and state.
    pub fn key(self) -> &'static str {
        match self {
            Self::Runs => "runs",
            Self::Repos => "repos",
            Self::Settings => "settings",
        }
    }

    /// The rail item's label.
    pub fn label(self) -> &'static str {
        match self {
            Self::Runs => "Runs",
            Self::Repos => "Repos",
            Self::Settings => "Settings",
        }
    }

    /// The rail item's icon.
    pub fn icon(self) -> &'static str {
        match self {
            Self::Runs => "icons/icon-flow.svg",
            Self::Repos => "icons/icon-repos.svg",
            Self::Settings => "icons/icon-cog.svg",
        }
    }

    /// The keyboard shortcut that opens this section, as the rail's
    /// accessibility label and the shortcuts sheet spell it.
    pub fn shortcut(self) -> &'static str {
        match self {
            Self::Runs => "Ctrl+1",
            Self::Repos => "Ctrl+2",
            Self::Settings => "Ctrl+3",
        }
    }

    /// The screen this section shows when it has not been told otherwise.
    pub fn screen(self) -> Option<Screen> {
        match self {
            Self::Runs => None,
            Self::Repos => Some(Screen::RepoFlows),
            Self::Settings => Some(Screen::Settings),
        }
    }
}

/// The list pane's default width for a section at the live text size: 360 on
/// Runs and the shell's 432 elsewhere, until a drag saves an override.
fn default_list_width(section: Section) -> f32 {
    theme::scaled(match section {
        Section::Runs => theme::RUNS_LIST_WIDTH,
        Section::Repos | Section::Settings => theme::LIST_WIDTH,
    })
}

/// The identity of an overlay a view snapshot remembers, by its stable key.
///
/// `None` is a plain page. Later tasks give each overlay that joins the history
/// one key (for example `"open-brief"`, `"review-confirm"`, `"picker"` or
/// `"new-run"`): opening it pushes the plain view, and closing it through
/// [`FlowApp::go_back`] consumes exactly that entry.
pub(crate) type OverlayId = Option<&'static str>;

/// The shared review-confirmation dialog's overlay key in a view snapshot.
pub(crate) const REVIEW_CONFIRM_OVERLAY: &str = "review-confirm";

/// The Add-repository page's overlay key in a view snapshot.
pub(crate) const ADD_REPO_OVERLAY: &str = "add-repo";

/// Which repository flow the Repos section is showing in Flow detail or the
/// flow-scoped editor.
///
/// The identity is the configured repository path plus the engine slot and the
/// file the store read; a scan refresh resolves the current [`FlowView`] from
/// the store by that path, so a reloaded/deleted flow can never leave a stale
/// graph behind. It is part of [`ViewSnapshot`] so Back from Flow detail or the
/// editor restores the exact route.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct FlowRoute {
    /// The configured repository path.
    pub(crate) repo: PathBuf,
    /// The engine's slot identity, when the flow had one.
    pub(crate) flow: Option<FlowRef>,
    /// The flow file the store read.
    pub(crate) path: PathBuf,
}

/// The honest problem a FlowView carries when its flow file disappeared from
/// the repository between scans.
const MISSING_FLOW_PROBLEM: &str =
    "This flow is no longer in the repository; press Back to flows to choose another.";

/// A route change a Flow detail or repository-flow event asked for.
///
/// The entities emit events without a window; the window applies the move at
/// the next frame, where it has the [`Window`] that history restore, focus and
/// the flow view need.
enum PendingNav {
    /// A repository landing's Needs you row asked for one run: the parent
    /// opens it through `FlowApp::open_run` next frame, where the window is
    /// available, and `open_run` pushes the repository view once so Back
    /// returns to it.
    OpenRun { key: crate::store::RunKey },
    /// A flow card was activated: open the flow-scoped editor for that flow.
    OpenFlowEditor {
        repo: PathBuf,
        flow: Option<FlowRef>,
        path: PathBuf,
    },
    /// **Create from default menu** on a repository with no flows: open the
    /// flow-scoped editor on the legacy slot with the shipped default menu.
    CreateFirstFlow { repo: PathBuf },
    /// The repository flow view's **Back to repositories** was pressed.
    BackToRepositories,
    /// The Add repository page accepted a resolved path.
    AddRepoSubmit { path: PathBuf },
    /// The Add repository page cancelled (Cancel or Escape).
    AddRepoCancel,
    /// The Add repository page's **Back to repositories** breadcrumb.
    AddRepoBackToRepositories,
}

/// What the flow editor's unsaved-changes guard will do once the person picks
/// Save or Discard. Every navigation that would replace the editor's working
/// copy stores its own continuation here, so Cancel simply drops it.
#[derive(Clone, Debug, PartialEq, Eq)]
enum FlowGuardAction {
    /// Title-bar Back / `Alt+←`.
    GoBack,
    /// The page head's **Back to <repo>**.
    FlowEditorBack,
    /// A rail section switch (including pressing Repos again).
    OpenSection(Section),
    /// A repository row selection (or All Repos) in the left list.
    SelectRepo(Option<PathBuf>),
    /// A flow card's route to the flow-scoped editor.
    OpenFlowEditor {
        repo: PathBuf,
        flow: Option<FlowRef>,
        path: PathBuf,
    },
    /// The Run rail's **Template** hand-off.
    OpenRunTemplate(PathBuf),
    /// Opening a run from a row or card.
    OpenRun(RunKey),
    /// The palette's **New run** command.
    NewRun(PathBuf),
    /// Opening the Add repository page over the editor.
    AddRepo,
    /// Closing the window.
    CloseWindow,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum FlowGuardPhase {
    Asking,
    Saving,
    Error,
}

/// The flow editor's Save / Discard / Cancel guard while a navigation waits.
struct FlowGuard {
    action: FlowGuardAction,
    phase: FlowGuardPhase,
    error: Option<String>,
}

/// The authoring seam a window without the app's authoring host gets: probes
/// and standalone windows never start an agent. Only an explicit Generate
/// reaches it, and it refuses without spawning a worker.
struct NoopAuthoring;

impl Authoring for NoopAuthoring {
    fn start(&self, request: AuthorRequest) -> Result<(), AuthorStartError> {
        Err(AuthorStartError::Worker {
            repo: request.target,
            reason: "no authoring host is attached to this window".to_owned(),
        })
    }

    fn cancel(&self, _repo: &Path) -> Result<(), String> {
        Ok(())
    }

    fn snapshot(&self, _repo: &Path) -> Option<AuthorSnapshot> {
        None
    }

    fn snapshots(&self) -> Vec<AuthorSnapshot> {
        Vec::new()
    }

    fn shutdown(&self) {}
}

/// The authoring seam [`FlowApp::new`] and [`FlowApp::with_quit`] use when no
/// host was injected: a no-op that starts nothing.
fn default_authoring() -> Arc<dyn Authoring> {
    Arc::new(NoopAuthoring)
}

/// One view the Back stack can return to, captured at the window seam.
///
/// Equality is the view's identity: every field except the scroll offsets
/// takes part, so scrolling the board, the run or a document never turns the
/// same view into a second history entry. The pure [`ViewState`] carries the
/// per-run selections and the rail state, and `overlay` is the extension point
/// for overlays that join the history later.
#[derive(Clone, Debug)]
pub(crate) struct ViewSnapshot {
    pub(crate) section: Section,
    pub(crate) selected_run: Option<RunKey>,
    /// The detail route; for a run it is the tab's screen.
    pub(crate) screen: Option<Screen>,
    /// The run tab while a run is open, in the pure three-tab vocabulary.
    pub(crate) run_tab: Option<RunTab>,
    pub(crate) selected_repo: Option<PathBuf>,
    /// The flow identity the Repos section is showing in Flow detail or the
    /// flow-scoped editor; `None` for the repository flow view.
    pub(crate) flow_route: Option<FlowRoute>,
    /// What the run's Template hand-off pinned while its repository flow is
    /// edited, so Back restores the pinned-run banner with the view.
    pub(crate) template_pin: Option<crate::ui::screens::workflow::TemplatePin>,
    pub(crate) filter: RunFilter,
    pub(crate) attention_first: bool,
    pub(crate) query: String,
    pub(crate) list_hidden: bool,
    pub(crate) list_narrow_override: Option<bool>,
    pub(crate) view_state: ViewState,
    pub(crate) overlay: OverlayId,
    pub(crate) board_scroll: gpui::Point<gpui::Pixels>,
    pub(crate) run_scroll: gpui::Point<gpui::Pixels>,
    /// The Documents reader's scroll offset, shared with its screen.
    pub(crate) documents_scroll: gpui::Point<gpui::Pixels>,
}

impl PartialEq for ViewSnapshot {
    fn eq(&self, other: &Self) -> bool {
        self.section == other.section
            && self.selected_run == other.selected_run
            && self.screen == other.screen
            && self.run_tab == other.run_tab
            && self.selected_repo == other.selected_repo
            && self.flow_route == other.flow_route
            && self.template_pin == other.template_pin
            && self.filter == other.filter
            && self.attention_first == other.attention_first
            && self.query == other.query
            && self.list_hidden == other.list_hidden
            && self.list_narrow_override == other.list_narrow_override
            && self.view_state == other.view_state
            && self.overlay == other.overlay
    }
}

/// One view of one document: the source it was built from, so a scan that
/// changed it replaces the read-only editor instead of showing stale markdown.
pub(crate) struct DocSlot {
    key: RunKey,
    source: String,
    /// The folder relative image and file links resolve against: the issue
    /// folder, so a link such as `attachments/<name>` keeps pointing at the
    /// same file when its markdown is shown from a task file or another
    /// document inside the issue.
    base_dir: Option<PathBuf>,
    editor: Entity<LiveEditorState>,
}

/// The open run's screen state. It is what the Run tab is showing rather than
/// what the scan knows, so it belongs to the open pane and is reset as one
/// value whenever the pane moves to another run or closes. Keeping it in one
/// struct is what replaced the five copies of a six-line reset block that had
/// already drifted.
#[derive(Default)]
pub(crate) struct RunScreenState {
    /// The open question's rendered markdown.
    pub question: Option<DocSlot>,
    /// The open question's title and the two approval sides. The title takes
    /// focus when a new question arrives so a screen reader announces it, and
    /// the two sides keep their own handles so Tab and the arrow keys move
    /// through the real radio group.
    pub question_title: Option<FocusHandle>,
    pub question_yes: Option<FocusHandle>,
    pub question_no: Option<FocusHandle>,
    /// The question the window's shared answer field belongs to. The field is
    /// one input for every run and every question, so its text is only valid
    /// for the question it was typed for; when this path changes (or the
    /// question closes) the draft is cleared before it can be read or sent.
    pub answer_for: Option<PathBuf>,
    /// Ticked labels of an open `multi` question.
    pub multi: Vec<String>,
    /// The question an answer is already in flight for. The card stays drawn
    /// until the next scan closes it, and this makes the Answer button a
    /// one-shot while that scan is pending.
    pub answer_pending: Option<PathBuf>,
    /// Why the last answer could not be written.
    pub answer_error: Option<String>,
    /// The Open brief overlay, while one is open. It is part of the per-run
    /// screen state so moving to another run or closing the pane takes it
    /// away, and its presence is the history snapshot's overlay identity.
    pub brief: Option<crate::ui::run::BriefState>,
    /// The shared review-confirmation modal, while one is open over Changes
    /// or the Run tab. It is part of the per-run screen state so moving to
    /// another run takes it away; its presence is the snapshot's overlay
    /// identity (`review-confirm`).
    pub review_modal: Option<crate::ui::review_modal::ReviewModalState>,
    /// Whether a held-result approval was just sent and the next scan has not
    /// shown it yet. Like `answer_pending`, it keeps both the Changes bar and
    /// the Run held-result card from offering the approval a second time.
    pub held_approval_pending: bool,
    /// Why the last start, resume, pause or abandon could not run, in the
    /// engine's own words.
    pub action_error: Option<String>,
    /// The run whose Abandon is waiting for its one-step confirmation.
    pub abandon_confirm: Option<RunKey>,
    /// The abandoned run whose Delete is waiting for its one-step
    /// confirmation. It resets with the menu and the pane.
    pub delete_confirm: Option<RunKey>,
    /// Whether the run head's overflow menu is open, and where its trigger
    /// painted last frame. It is part of the per-run view state and resets
    /// with the pane.
    pub run_menu_open: bool,
    pub run_menu_anchor: Rc<RefCell<Option<Bounds<gpui::Pixels>>>>,
    /// The issue folder the run screen is showing, for the host's calls.
    pub issue: Option<PathBuf>,
    /// The selected step/task record's background read state and markdown
    /// editor slots. It resets with the pane and is keyed by the selected
    /// step/task, so another task's files or logs never paint into the record.
    pub record: crate::ui::run::RecordState,
    /// The Needs triage band's editable spec: its editor, the text the draft
    /// is compared against and the background read state. It resets with the
    /// pane like the rest of the run screen state.
    pub triage: crate::ui::run::TriageEdit,
    /// The explicit read-only "Explain this failure" action: passive Agent
    /// availability, at most one request, and its result or named error.
    pub explain: crate::ui::run_explain::ExplainState,
    /// Async Run-screen preflight: (in-flight key, last completed `(key, report)`).
    pub preflight_cache: RunPreflightCacheCell,
}

type RunPreflightCacheCell = RefCell<(
    Option<crate::ui::preflight::RunPreflightKey>,
    Option<(
        crate::ui::preflight::RunPreflightKey,
        warp_flow_core::doctor::DoctorReport,
    )>,
)>;

impl RunScreenState {
    /// Forget everything the previous run left on screen.
    pub fn reset(&mut self) {
        *self = Self::default();
    }
}

impl DocSlot {
    /// The read-only editor this slot holds, for a render path that only needs
    /// to draw it.
    pub(crate) fn editor(&self) -> &Entity<LiveEditorState> {
        &self.editor
    }

    /// Whether this slot already holds `source` for `key` at the same base
    /// folder, so the record's prepare pass does not rebuild an unchanged
    /// document every frame.
    pub(crate) fn shows(&self, key: &RunKey, source: &str, base_dir: Option<&Path>) -> bool {
        &self.key == key && self.source.as_str() == source && self.base_dir.as_deref() == base_dir
    }
}

/// The app window's state.
/// Where each card was painted, in window coordinates: `(run, bounds)` pairs the
/// board's lanes fill during prepaint.
type CardBounds = Rc<RefCell<Vec<(RunKey, Bounds<gpui::Pixels>)>>>;
/// Where each repository row painted, for the Menu key's context menu.
type RowBounds = Rc<RefCell<Vec<(PathBuf, Bounds<gpui::Pixels>)>>>;

/// One in-app notice: the run, the event, and the two lines the card draws.
pub(crate) struct Notice {
    id: u64,
    kind: NoticeKind,
    title: String,
    body: String,
    key: RunKey,
}

/// One repository row's context menu: which row, where the pointer opened it,
/// and whether the two-step Remove has been armed.
#[derive(Clone, Debug)]
pub(crate) struct RepoMenuState {
    pub path: PathBuf,
    pub at: gpui::Point<gpui::Pixels>,
    pub remove_armed: bool,
}

/// One board card's context menu: which run card, where the pointer opened
/// it, and the roving keyboard cursor over its enabled rows.
#[derive(Clone, Debug)]
pub(crate) struct BoardCardMenuState {
    pub key: RunKey,
    pub at: gpui::Point<gpui::Pixels>,
    pub cursor: usize,
}

pub struct FlowApp {
    pub(crate) settings: store::Settings,
    pub(crate) snapshot: Snapshot,
    pub(crate) scanning: bool,
    /// Every run's state at the last scan, so a transition is announced once.
    announced: std::collections::HashMap<RunKey, (RunState, bool)>,
    /// The first scan only seeds `announced`: the runs it finds were already
    /// there, and greeting a person with their whole board is noise.
    announce_ready: bool,
    /// Whether this window was active at the last scan, for the desktop gate:
    /// a bubble for something the window already shows is duplication. `None`
    /// before the first poll, which the gate reads as focused so a launch does
    /// not open with a wall of them.
    window_focused: Option<bool>,
    /// Identical desktop notices inside five seconds collapse, so a burst of
    /// one event is one bubble.
    notice_dedup: warpui_kit_platform::desktop_notify::Dedup,
    /// The in-app notices, oldest first. The desktop channel is `notify`.
    pub(crate) notices: Vec<Notice>,
    next_notice: u64,
    /// Which run of the scan loop is current, so a restart retires the old one.
    scan_generation: u64,
    /// The engine host: one blocking run per repository, in memory.
    pub(crate) host: Arc<Host>,
    /// The flow-authoring seam the repository flow view's composer shares with
    /// the app's quit guard. A normal window gets the app's `AuthorHost`; a
    /// probe or a standalone window gets a no-op that starts nothing.
    pub(crate) authoring: Arc<dyn Authoring>,
    /// The board the door answers with: the snapshot this window adopts. The
    /// door never scans; this handle is the one source of truth they share.
    pub(crate) board: SharedBoard,
    /// The host's in-memory snapshot, adopted only when it changes.
    pub(crate) host_snapshot: HostSnapshot,
    /// The rail section the window shows.
    pub(crate) section: Section,
    /// The memory-only Back stack: the views a Back press returns to, newest
    /// last. Empty exactly when Back is disabled.
    pub(crate) history: History<ViewSnapshot>,
    /// The memory-only per-run selections and session rail/tab state.
    pub(crate) view_state: ViewState,
    /// Which runs the run column lists.
    pub(crate) filter: RunFilter,
    /// The default Attention First board lens: Waiting on you + Blocked in
    /// those two lanes. It is view state, mutually exclusive with `filter`;
    /// `All runs` (or any ordinary filter) turns it off.
    pub(crate) attention_first: bool,
    /// The title-bar search query; empty until the search UI (Task 14) writes
    /// it. Never persisted.
    pub(crate) query: String,
    /// The title-bar search's one kit input. Its Change events write `query`
    /// as view state; `Ctrl/Cmd+K` focuses it and selects its text.
    pub(crate) search_field: Entity<InputState>,
    /// The search input's focus handle, stored once so the chord and the
    /// paint path read the same handle the kit widget owns.
    pub(crate) search_focus: FocusHandle,
    /// Whether the title bar's Run statuses popover is open. It is memory-only
    /// and never part of the history snapshot or disk state.
    pub(crate) status: crate::ui::status_group::StatusState,
    /// The command palette / contextual action panel overlay: memory-only
    /// view state, never part of the history snapshot or disk state.
    pub(crate) palette: crate::ui::palette::PaletteState,
    /// The status-group trigger's focus handle, so closing the popover returns
    /// focus to the control that opened it.
    pub(crate) status_focus: FocusHandle,
    /// The status popover's roving list focus and cursor: one tab stop whose
    /// arrows walk every listed run and Enter opens it.
    pub(crate) status_list_focus: FocusHandle,
    pub(crate) status_cursor: Rc<RefCell<usize>>,
    /// Whether the board's filter menu is open.
    pub(crate) filter_open: bool,
    /// The filter trigger's focus handle, so Escape and a chosen row return
    /// the keyboard to the menu button.
    pub(crate) filter_focus: FocusHandle,
    /// The lane index's roving focus handle and cursor lane: the index is one
    /// tab stop whose arrows walk every lane and Enter reveals it.
    pub(crate) lane_index_focus: FocusHandle,
    pub(crate) lane_cursor: Rc<RefCell<usize>>,
    /// Focus handles of the shell controls the keyboard probes drive
    /// directly: the three rail items, Back, the list toggle, and the
    /// Attention-First empty state's Show all runs action.
    pub(crate) runs_rail_focus: FocusHandle,
    pub(crate) repos_rail_focus: FocusHandle,
    pub(crate) settings_rail_focus: FocusHandle,
    pub(crate) back_focus: FocusHandle,
    pub(crate) list_toggle_focus: FocusHandle,
    pub(crate) empty_all_runs_focus: FocusHandle,
    /// The All runs row of the board filter menu, for the menu keyboard probe.
    pub(crate) filter_all_focus: FocusHandle,
    /// One focus handle per Settings group row, in [`SettingsGroup::ALL`]
    /// order.
    pub(crate) settings_group_focuses: Vec<FocusHandle>,
    /// Where the last frame painted the board's filter trigger, so the
    /// deferred menu anchors under it.
    pub(crate) filter_anchor: Rc<RefCell<Option<Bounds<gpui::Pixels>>>>,
    /// The Runs list pane's focus handle: the repository scope list owns its
    /// own keyboard cursor, separate from the board's cursor.
    pub(crate) runs_list_focus: FocusHandle,
    /// The Runs list's scope cursor: `None` is the All Repos row.
    pub(crate) scope_cursor: Option<PathBuf>,
    /// The key map that moves the keyboard between the list and the detail:
    /// left/right and Tab/Shift+Tab belong to the window's two panes, while
    /// up/down stay with the focused list.
    pub(crate) pane_nav: Rc<PaneNav>,
    /// The window's one read-only text menu anchor: selectable markdown gets
    /// Cut/Copy's missing half from the kit.
    pub(crate) text_menu: Entity<TextMenuAnchor>,
    /// Whether the keyboard-shortcut sheet is up, and where its card holds the
    /// keyboard while it is.
    pub(crate) shortcuts_open: bool,
    pub(crate) shortcuts_focus: FocusHandle,
    /// The focus handle the sheet took focus from, restored when it closes.
    pub(crate) shortcuts_return_focus: Option<FocusHandle>,
    /// Whether the person folded the list pane away (`Ctrl+\`, or the title
    /// bar's toggle). This is the preference: the Runs list also folds away on
    /// its own below [`theme::AUTO_FOLD_WIDTH`] without changing it.
    pub(crate) list_hidden: bool,
    /// This session's explicit override of the Runs auto-fold at a narrow
    /// window: `Some(true)` hides, `Some(false)` shows, `None` lets the
    /// auto-fold decide. The toggle (and `Ctrl+\`) sets it while the list is
    /// auto-folded so the toggle can bring the list back at 940 px; leaving
    /// the narrow Runs view clears it and returns to `list_hidden`.
    pub(crate) list_narrow_override: Option<bool>,
    /// The list pane's live width: the owner's dragged width when one is saved,
    /// else 360 on Runs and 432 elsewhere, always through
    /// `shell::clamp_list_width`. [`FlowApp::render`] keeps it in step with the
    /// section before either pane reads it.
    pub(crate) list_width: f32,
    /// The settings group the section's list selected.
    pub(crate) settings_group: SettingsGroup,
    /// Whether the About page's license dialog is up, and the document it
    /// shows: the family's modal, opened by the Legal card's View license in
    /// Settings › About.
    pub(crate) about_license_open: bool,
    pub(crate) about_license: Option<Entity<LiveEditorState>>,
    /// The New run form, while it is open. It owns the request, the files
    /// attached to it and the folder the request resolves to.
    pub(crate) new_run: Option<crate::ui::new_run::NewRunForm>,
    /// The Add repository page, while it is open. It owns the path field, its
    /// inline error and the candidate facts; the window owns its route,
    /// history, settings write and landing on the new repository's flow view.
    pub(crate) add_repo: Option<Entity<ReposAddPage>>,
    /// A repository added through the Add page whose fresh scan has not landed
    /// yet. Its flow view is rebuilt from the snapshot that carries it, so a
    /// new no-flow repository still opens with the composer expanded.
    pending_added_repo: Option<PathBuf>,
    /// The run a just-created issue folder becomes. The next scan that holds
    /// it selects and opens it, so a create lands on the run, not the board.
    pub(crate) pending_run: Option<RunKey>,
    /// Whether the list pane's edge is being dragged. The pointer's window
    /// position drives the width until the button comes up, and the width is
    /// remembered on release.
    pub(crate) list_resizing: bool,
    /// `None` is the "All repos" row.
    pub(crate) selected_repo: Option<PathBuf>,
    /// The Repositories list's active filter chip.
    pub(crate) repo_filter: store::RepoFilter,
    /// The Repositories list's sort order.
    pub(crate) repo_sort: store::RepoSort,
    /// The Repositories list's keyboard cursor: `None` is the All Repos row.
    pub(crate) repo_cursor: Option<PathBuf>,
    /// Whether the sort menu is open, and where its trigger was painted.
    pub(crate) repo_sort_open: bool,
    pub(crate) repo_sort_anchor: Rc<RefCell<Option<Bounds<gpui::Pixels>>>>,
    /// The sort trigger's focus stop: the trigger opens the menu, and the
    /// menu returns focus here when it closes.
    pub(crate) repo_sort_focus: FocusHandle,
    /// The New run button's focus stop, shared by the list header and the
    /// narrow title-bar copy so the primary action is keyboard reachable.
    pub(crate) runs_new_focus: FocusHandle,
    /// The open repository row menu, at the pointer where it was requested.
    pub(crate) repo_menu: Option<RepoMenuState>,
    /// The context menu's keyboard owner: Escape closes it.
    pub(crate) repo_menu_focus: FocusHandle,
    /// The open board card context menu and its keyboard focus owner.
    pub(crate) board_card_menu: Option<BoardCardMenuState>,
    pub(crate) board_card_menu_focus: FocusHandle,
    /// Where each repository row was painted, so the Menu key can open the
    /// context menu at its row.
    pub(crate) repo_row_bounds: RowBounds,
    /// The run whose detail pane is open.
    pub(crate) selected_run: Option<RunKey>,
    /// The board's keyboard cursor; distinct from the open run.
    pub(crate) cursor: Option<RunKey>,
    pub(crate) board_focus: FocusHandle,
    pub(crate) board_scroll: ScrollHandle,
    /// Where the last frame painted each card, in window coordinates. The cards
    /// are nested inside their lanes, so the scroll handle cannot reach them
    /// by index; this is what [`FlowApp::reveal_cursor`] measures against.
    pub(crate) card_bounds: CardBounds,
    pub(crate) rail_scroll: ScrollHandle,
    /// The screen the detail shows. `None` in the Runs section means no run is
    /// open, so the run column has the whole pane; Repos and Settings each show
    /// their own screens.
    pub(crate) screen: Option<Screen>,
    /// Which repository flow the Repos section is showing in Flow detail or
    /// the flow-scoped editor; `None` for the repository flow view.
    pub(crate) flow_route: Option<FlowRoute>,
    /// What the run's Template hand-off pinned while its repository flow is
    /// edited; cleared on any ordinary flow-editor entry.
    template_pin: Option<crate::ui::screens::workflow::TemplatePin>,
    /// The route flow/detail events asked for, applied at the next frame while
    /// the window is available.
    pending_nav: Option<PendingNav>,
    /// The flow editor's unsaved-changes guard, when a navigation would lose
    /// the working copy (or the window is closing).
    flow_guard: Option<FlowGuard>,
    /// The guard dialog's focus handle.
    flow_guard_focus: FocusHandle,
    /// Where focus returns when the guard is cancelled.
    flow_guard_return_focus: Option<FocusHandle>,
    /// Whether the window is maximized, read in `render` so the zoom button's
    /// glyph follows the compositor.
    pub(crate) maximized: bool,
    /// Whether the zoom control is drawn at all: a floating Wayland surface
    /// has no maximize state, so the button would be a dead control there.
    pub(crate) zoom_available: bool,
    /// A retry frame was asked for while the compositor had not listed this
    /// window yet.
    pub(crate) zoom_retry: bool,
    /// Set by a press on the title bar and cleared by the first motion: the
    /// press that starts a window drag must never look like a click.
    pub(crate) titlebar_should_move: bool,
    /// The five screens that are their own entities (S5).
    pub(crate) screens: Screens,
    /// The run screen's scrolling content.
    pub(crate) run_focus: FocusHandle,
    /// The Run tab's rail separator: focused while Left/Right/Home/End resize
    /// the split.
    pub(crate) rail_focus: FocusHandle,
    /// The Open brief dialog's focus handle: focused while it is up so Escape
    /// closes the dialog rather than the run behind it.
    pub(crate) brief_focus: FocusHandle,
    /// Monotonic tokens for the brief's background folder/task reads, so a
    /// read started before a brief was closed can never paint into a later one.
    pub(crate) brief_reads: crate::ui::task_read::ReadGeneration,
    /// The shared confirmation's note field (used by Request changes).
    pub(crate) review_note: Entity<InputState>,
    /// The confirmation dialog's focus handle: focused while it is up so Esc
    /// closes the dialog rather than the screen behind it.
    pub(crate) review_modal_focus: FocusHandle,
    /// Monotonic tokens for the confirmation's result-scope task reads, so a
    /// read started before the dialog closed can never paint into a later one.
    pub(crate) review_reads: crate::ui::task_read::ReadGeneration,
    /// Whether the Run tab's rail separator is being dragged.
    pub(crate) rail_resizing: bool,
    /// The Runs detail itself: where the focus waits while the list is folded,
    /// so a key pressed from the list still reaches the window.
    pub(crate) detail_focus: FocusHandle,
    pub(crate) run_scroll: ScrollHandle,
    /// The open run's screen state: the question it is showing, the picks and
    /// the last error. One value, reset once, so opening a second run cannot
    /// inherit the first one's card.
    pub(crate) run_ui: RunScreenState,
    /// Monotonic request ids for the run-level Explain action. It lives
    /// outside `run_ui` so a result from a previous run can never match a new
    /// request after the run state resets.
    pub(crate) next_explain_request: u64,
    /// Monotonic generation for the passive Agent availability check. It lives
    /// outside `run_ui` so a check started before a run switch cannot
    /// overwrite the new run's availability after the state resets.
    pub(crate) explain_availability_generation: u32,
    /// The single-line answer field a `text` (or unknown-kind) question uses.
    pub(crate) answer_field: Entity<InputState>,
    /// The multi-line answer field a `text` question writes its answer from.
    /// Like `answer_field`, one entity is shared by every run and question and
    /// its draft is scoped to the question it was typed for.
    pub(crate) answer_area: Entity<TextareaState>,
    /// The repository whose row's Forget affordance is armed. The list pane is
    /// the one place a repository is added or forgotten (ADR-0015), and the
    /// affordance takes two presses: the first arms the row and the second
    /// forgets it, so a slip cannot drop a repository. The checkout on disk is
    /// never touched.
    pub(crate) forget_armed: Option<PathBuf>,
    window_title: String,
    /// The quit path, run when this view is released with the last window.
    /// [`crate::app::Quit`] says why it is a `Drop` and not an observer. It is
    /// never read: being held is its whole job.
    #[expect(dead_code, reason = "held for its Drop, which is the quit path")]
    pub(crate) quit: QuitOnDrop,
}

impl FlowApp {
    /// Build the window, remember the launch's `--repo` arguments and start
    /// the background scan. The first snapshot lands after the first frame.
    pub fn new(launch: Launch, window: &mut Window, cx: &mut Context<Self>) -> Self {
        Self::with_board(
            launch,
            Arc::new(Host::new()),
            SharedBoard::new(),
            window,
            cx,
        )
    }

    /// Build the window over `host`. The app uses [`FlowApp::new`]; a headless
    /// probe passes a host whose factory is a fake driver, so no probe reaches
    /// warp-agent's door.
    #[doc(hidden)]
    pub fn with_host(
        launch: Launch,
        host: Arc<Host>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        Self::with_board(launch, host, SharedBoard::new(), window, cx)
    }

    /// Build the window over the host and board handle the app's bootstrap
    /// created: the window shows the board the door answers with, and the door
    /// publishes the host snapshot the window renders. With no door to
    /// withdraw, a probe's window still asks its host to stop on the way out.
    pub fn with_board(
        launch: Launch,
        host: Arc<Host>,
        board: SharedBoard,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let quit = QuitOnDrop::new(Quit::new(None, Arc::clone(&host)));
        Self::with_quit(launch, host, board, quit, window, cx)
    }

    /// Build the window over `host` and an explicit authoring seam. A probe
    /// passes a fake [`Authoring`] to prove the composer's Generate uses the
    /// injected host and to assert no agent is started on passive paths.
    #[doc(hidden)]
    pub fn with_author(
        launch: Launch,
        host: Arc<Host>,
        authoring: Arc<dyn Authoring>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        Self::with_board_and_author(launch, host, SharedBoard::new(), authoring, window, cx)
    }

    /// [`FlowApp::with_board`] with an explicit authoring seam.
    #[doc(hidden)]
    pub fn with_board_and_author(
        launch: Launch,
        host: Arc<Host>,
        board: SharedBoard,
        authoring: Arc<dyn Authoring>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let quit = QuitOnDrop::new(Quit::new(None, Arc::clone(&host)));
        Self::with_quit_and_author(launch, host, board, authoring, quit, window, cx)
    }

    /// [`FlowApp::with_board`] carrying the app's quit path: the door goes down
    /// and the host stops when this view is released, which the last window's
    /// close does before gpui asks anyone to quit.
    pub fn with_quit(
        launch: Launch,
        host: Arc<Host>,
        board: SharedBoard,
        quit: QuitOnDrop,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        Self::with_quit_and_author(launch, host, board, default_authoring(), quit, window, cx)
    }

    /// [`FlowApp::with_quit`] carrying the authoring seam the composer shares
    /// with the app's quit guard.
    ///
    /// The app's bootstrap passes the same `Arc<AuthorHost>` the guard keeps,
    /// so a quit cancels and cleans up every active draft; a window built
    /// without one uses the no-op seam that starts nothing.
    pub fn with_quit_and_author(
        launch: Launch,
        host: Arc<Host>,
        board: SharedBoard,
        authoring: Arc<dyn Authoring>,
        quit: QuitOnDrop,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let mut settings = store::Settings::load();
        if settings.remember(&launch.repos) {
            let repos = settings.repos.clone();
            store::Settings::update(|saved| saved.repos = repos);
        }
        let board_focus = cx.focus_handle();
        let runs_list_focus = cx.focus_handle();
        let repo_menu_focus = cx.focus_handle();
        let board_card_menu_focus = cx.focus_handle();
        let repo_sort_focus = cx.focus_handle().tab_stop(true);
        let runs_new_focus = cx.focus_handle().tab_stop(true);
        let run_focus = cx.focus_handle().tab_stop(true);
        let rail_focus = cx.focus_handle();
        let brief_focus = cx.focus_handle();
        let review_modal_focus = cx.focus_handle();
        let flow_guard_focus = cx.focus_handle();
        let detail_focus = cx.focus_handle();
        let status_focus = cx.focus_handle().tab_stop(true);
        let status_list_focus = cx.focus_handle().tab_stop(true);
        let filter_focus = cx.focus_handle().tab_stop(true);
        let lane_index_focus = cx.focus_handle().tab_stop(true);
        let runs_rail_focus = cx.focus_handle().tab_stop(true);
        let repos_rail_focus = cx.focus_handle().tab_stop(true);
        let settings_rail_focus = cx.focus_handle().tab_stop(true);
        let back_focus = cx.focus_handle().tab_stop(true);
        let list_toggle_focus = cx.focus_handle().tab_stop(true);
        let empty_all_runs_focus = cx.focus_handle().tab_stop(true);
        let filter_all_focus = cx.focus_handle().tab_stop(true);
        let settings_group_focuses = SettingsGroup::ALL
            .iter()
            .map(|_| cx.focus_handle().tab_stop(true))
            .collect();
        let answer_field =
            cx.new(|cx| InputState::new(window, cx).placeholder("Or write the answer yourself"));
        let answer_area = cx.new(|cx| {
            TextareaState::new(window, cx)
                .rows(3)
                .placeholder("Write the answer")
        });
        let review_note =
            cx.new(|cx| InputState::new(window, cx).placeholder("Write what should change"));
        let search_field = cx.new(|cx| {
            InputState::new(window, cx).placeholder(crate::ui::chrome::SEARCH_RUNS_PLACEHOLDER)
        });
        let search_focus = search_field.read(cx).focus_handle(cx);
        let palette_field = cx.new(|cx| {
            InputState::new(window, cx).placeholder(crate::ui::palette::PALETTE_PLACEHOLDER)
        });
        let palette_focus = palette_field.read(cx).focus_handle(cx);
        let palette_confirm_cancel_focus = cx.focus_handle().tab_stop(true);
        // Typing in the title-bar field is a view-state change: it writes the
        // window query and never pushes history.
        cx.subscribe(&search_field, |this, _, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change) {
                let query = this.search_field.read(cx).value().to_string();
                this.set_query(query, cx);
            }
        })
        .detach();
        // The palette's one input writes the overlay's filter query only.
        cx.subscribe(&palette_field, |this, _, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change) {
                let query = this.palette.input.read(cx).value().to_string();
                this.palette_set_query(query, cx);
            }
        })
        .detach();
        let pane_nav = Rc::new(PaneNav::new());
        let text_menu = text_menu::install(cx);
        let shortcuts_focus = cx.focus_handle();
        // The answer field is FlowApp state: a keystroke must repaint the
        // Submit button that reads whether the field is empty.
        cx.observe(&answer_field, |_, _, cx| cx.notify()).detach();
        cx.observe(&answer_area, |_, _, cx| cx.notify()).detach();
        // The text area drives the card's disabled reason and Answer button,
        // so every edit repaints the window.
        cx.subscribe(&answer_area, |this, _, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change) {
                // Typing a text answer clears an "answer first" rejection, as
                // choosing an option does on the option rows.
                this.run_ui.answer_error = None;
                cx.notify();
            }
        })
        .detach();
        // The confirmation's note field decides whether its confirm is enabled.
        cx.observe(&review_note, |_, _, cx| cx.notify()).detach();
        window.focus(&board_focus, cx);
        let window_handle = cx.entity().downgrade();
        let screens = Screens::new(Arc::clone(&host), settings.clone(), Some(window_handle), cx);
        let list_width = settings.list_width.map_or_else(
            || default_list_width(Section::Runs),
            shell::clamp_list_width,
        );
        // The remembered sort opens restored, so the first frame already
        // orders both lists the way the owner left them.
        let settings_repo_sort = settings.repo_sort;
        let mut app = Self {
            settings,
            snapshot: Snapshot::default(),
            scanning: false,
            announced: std::collections::HashMap::new(),
            announce_ready: false,
            window_focused: None,
            notice_dedup: warpui_kit_platform::desktop_notify::Dedup::default(),
            notices: Vec::new(),
            next_notice: 0,
            scan_generation: 0,
            host,
            authoring,
            board,
            host_snapshot: HostSnapshot::default(),
            section: Section::Runs,
            history: History::new(),
            view_state: ViewState::new(),
            filter: RunFilter::default(),
            attention_first: true,
            query: String::new(),
            search_field,
            search_focus,
            status: crate::ui::status_group::StatusState::default(),
            palette: crate::ui::palette::PaletteState::new(
                palette_field,
                palette_focus,
                palette_confirm_cancel_focus,
            ),
            status_focus,
            status_list_focus,
            status_cursor: Rc::new(RefCell::new(0)),
            filter_open: false,
            filter_focus,
            lane_index_focus,
            lane_cursor: Rc::new(RefCell::new(0)),
            runs_rail_focus,
            repos_rail_focus,
            settings_rail_focus,
            back_focus,
            list_toggle_focus,
            empty_all_runs_focus,
            filter_all_focus,
            settings_group_focuses,
            filter_anchor: Rc::new(RefCell::new(None)),
            runs_list_focus,
            scope_cursor: None,
            pane_nav,
            text_menu,
            shortcuts_open: false,
            shortcuts_focus,
            shortcuts_return_focus: None,
            list_hidden: false,
            list_narrow_override: None,
            list_width,
            settings_group: SettingsGroup::default(),
            list_resizing: false,
            about_license_open: false,
            about_license: None,
            new_run: None,
            add_repo: None,
            pending_added_repo: None,
            pending_run: None,
            selected_repo: None,
            repo_filter: store::RepoFilter::default(),
            repo_sort: settings_repo_sort,
            repo_cursor: None,
            repo_sort_open: false,
            repo_sort_anchor: Rc::new(RefCell::new(None)),
            repo_sort_focus,
            runs_new_focus,
            repo_menu: None,
            repo_menu_focus,
            board_card_menu: None,
            board_card_menu_focus,
            repo_row_bounds: Rc::new(RefCell::new(Vec::new())),
            selected_run: None,
            cursor: None,
            board_focus,
            board_scroll: ScrollHandle::new(),
            card_bounds: Rc::new(RefCell::new(Vec::new())),
            rail_scroll: ScrollHandle::new(),
            screen: None,
            flow_route: None,
            template_pin: None,
            pending_nav: None,
            flow_guard: None,
            flow_guard_focus,
            flow_guard_return_focus: None,
            maximized: false,
            zoom_available: true,
            zoom_retry: false,
            titlebar_should_move: false,
            screens,
            run_focus,
            rail_focus,
            brief_focus,
            brief_reads: crate::ui::task_read::ReadGeneration::default(),
            review_note,
            review_modal_focus,
            review_reads: crate::ui::task_read::ReadGeneration::default(),
            rail_resizing: false,
            detail_focus,
            run_scroll: ScrollHandle::new(),
            run_ui: RunScreenState::default(),
            next_explain_request: 0,
            explain_availability_generation: 0,
            answer_field,
            answer_area,
            forget_armed: None,
            window_title: String::new(),
            quit,
        };
        app.restore_last_view();
        app.focus_screen(window, cx);
        app.start_scan(cx);
        app.start_host_poll(cx);
        // The guard advances when a save it started finishes: the workflow
        // entity notifies its observers from `finish_save`, and the next window
        // frame either leaves through the stored action or shows the error.
        let workflow = app.screens.workflow_for_probe();
        cx.observe(&workflow, |this, _, cx| {
            if this.flow_guard.is_some() {
                cx.notify();
            }
        })
        .detach();
        // A dirty flow editor guards the window's close too: the close is
        // refused, the guard opens with the close as its continuation, and
        // Save/Discard close the window afterwards. The handler compares the
        // editor's state through the same guard the navigation paths use.
        let close_handle = cx.entity().downgrade();
        window.on_window_should_close(cx, move |window, cx| {
            let mut allow = true;
            if let Some(app) = close_handle.upgrade() {
                allow = app.update(cx, |this, cx| !this.flow_guard_blocks_close(window, cx));
            }
            allow
        });
        app
    }

    /// Poll the engine's files every [`store::POLL_INTERVAL`] on the background
    /// executor. This gpui rev does not service cross-thread channel wakeups
    /// on foreground tasks, so the scan polls instead of waiting for a push.
    ///
    /// A run of the loop is stamped with a generation: a repository added or
    /// forgotten starts a new one with the new list, and the old loop notices
    /// the stamp on its next tick and stops, so two loops never scan at once.
    fn start_scan(&mut self, cx: &mut Context<Self>) {
        let repos = self.settings.repos.clone();
        self.scanning = true;
        self.scan_generation = self.scan_generation.wrapping_add(1);
        let generation = self.scan_generation;
        // One scanner per loop: the memory is what makes the two-second poll
        // cheap, and a restarted loop starts cold rather than carrying another
        // repository list's readings.
        let scanner = std::sync::Arc::new(std::sync::Mutex::new(store::Scanner::new()));
        cx.spawn(async move |this, cx| {
            loop {
                let scan_repos = repos.clone();
                let scanner = std::sync::Arc::clone(&scanner);
                let next = cx
                    .background_executor()
                    .spawn(async move {
                        let mut scanner = scanner
                            .lock()
                            .unwrap_or_else(std::sync::PoisonError::into_inner);
                        scanner.scan(&scan_repos)
                    })
                    .await;
                let keep_going = this.update(cx, |this, cx| {
                    if this.scan_generation != generation {
                        return false;
                    }
                    this.adopt_snapshot(next, cx);
                    true
                });
                if !keep_going.unwrap_or(false) {
                    break;
                }
                cx.background_executor().timer(store::POLL_INTERVAL).await;
                // The loop does not re-arm the "reading" flag: it is set once
                // when the loop starts and cleared by the reading that lands.
                // Re-arming it every tick made `adopt_snapshot`'s early return
                // unreachable and repainted the whole window every two seconds
                // for a board that had not moved. This only checks the window
                // is still there, so the loop ends when it closes.
                if this
                    .update(cx, |this, _cx| this.scan_generation == generation)
                    .is_err()
                {
                    break;
                }
            }
        })
        .detach();
    }

    /// Set the "reading repositories" flag, notifying only on a transition.
    ///
    /// The flag drives two pieces of chrome (the activity chip and the board's
    /// empty note), so setting it to the value it already has changes nothing
    /// to draw. The scan loop runs every [`store::POLL_INTERVAL`], and an
    /// unconditional `notify` there repainted the window forever.
    pub(crate) fn set_scanning(&mut self, scanning: bool) -> bool {
        Self::scanning_changed(&mut self.scanning, scanning)
    }

    /// The rule [`FlowApp::set_scanning`] applies: write the flag, report
    /// whether it moved.
    ///
    /// Split out so the loop's "one arm, one clear, nothing per tick" contract
    /// is testable without a window.
    fn scanning_changed(scanning: &mut bool, value: bool) -> bool {
        let changed = *scanning != value;
        *scanning = value;
        changed
    }

    /// Adopt a finished scan. The snapshot is the only data compared: an
    /// unchanged poll keeps the frame, a changed one notifies.
    pub(crate) fn adopt_snapshot(&mut self, next: Snapshot, cx: &mut Context<Self>) {
        let changed = self.snapshot != next;
        // The reading that produced `next` is finished: clearing the flag is a
        // transition only the first time, and `notify` below covers it.
        let was_scanning = self.set_scanning(false);
        // Poll the window's focus on the same beat as the scan, before the
        // announcement that reads it: a run that finished while the person was
        // looking at the window must not raise a bubble over it, and one that
        // finished while they were away must. Recomputed on every poll, not
        // only on a change, so the answer is not stale on the frame that needs
        // it.
        let was_focused = self.window_focused;
        self.window_focused = Some(Self::any_window_active(cx));
        let became_focused = was_focused == Some(false) && self.window_focused == Some(true);
        if became_focused {
            self.refresh_explain_availability(cx);
        }
        if !changed {
            // The snapshot is the only data compared, so an unchanged poll
            // keeps the frame — but the first reading still has to drop the
            // "reading repositories" chrome it was armed with. An open live
            // run also repaints on the same beat so the head's elapsed total
            // and `Now` clock keep moving while no artifact changed.
            let ticking = self.section == Section::Runs
                && self.selected_run.as_ref().is_some_and(|key| {
                    self.snapshot
                        .find(key)
                        .is_some_and(|run| !run.status.is_terminal())
                });
            if was_scanning || ticking {
                cx.notify();
            }
            return;
        }
        // What moved is news; the snapshot being replaced is the "before".
        self.announce(&next, cx);
        self.snapshot = next;
        // The board the door answers with is the snapshot this window just
        // adopted: one source of truth, and the door never runs a scan.
        self.board.publish(self.snapshot.clone());
        self.reconcile_selection();
        self.settle_pending_added_repo(cx);
        self.refresh_repo_flows_view(cx);
        self.select_pending_run(cx);
        self.refresh_screens(None, cx);
        cx.notify();
    }

    /// Announce the runs whose state changed since the last scan.
    ///
    /// The first scan only seeds the map: a window opening on a board full of
    /// waiting runs should not greet the person with a card for each. After
    /// that, a change is news — a run that asks a question, blocks or finishes
    /// — and the settings document says which of those to announce and whether
    /// the desktop is told as well.
    /// Whether any of this app's windows is active. Any one counts, so moving
    /// between the main window and a dialog is not a focus loss.
    fn any_window_active(cx: &mut gpui::App) -> bool {
        cx.windows().into_iter().any(|handle| {
            handle
                .update(cx, |_, window, _| window.is_window_active())
                .unwrap_or(false)
        })
    }

    fn announce(&mut self, next: &Snapshot, cx: &mut Context<Self>) {
        if !self.announce_ready {
            self.announce_ready = true;
            self.announced = next
                .active_runs()
                .map(|run| (run.key.clone(), (run.status, run.question.is_some())))
                .collect();
            return;
        }
        let preferences = store::Settings::load().notifications;
        let mut fresh = Vec::new();
        for run in next.active_runs() {
            let now = (run.status, run.question.is_some());
            if self.announced.get(&run.key).copied() == Some(now) {
                continue;
            }
            let Some(kind) = notify::kind_of(now.0, now.1) else {
                continue;
            };
            let enabled = match kind {
                NoticeKind::Waiting => preferences.waiting,
                NoticeKind::Blocked => preferences.blocked,
                NoticeKind::Finished => preferences.finished,
            };
            if !enabled {
                continue;
            }
            let body = match kind {
                NoticeKind::Waiting => run
                    .question
                    .as_ref()
                    .map(|question| question.title.clone())
                    .unwrap_or_else(|| "A question is waiting.".to_owned()),
                NoticeKind::Blocked => run
                    .stop_reason
                    .clone()
                    .unwrap_or_else(|| format!("stopped at `{}`", run.step)),
                NoticeKind::Finished => "The run finished.".to_owned(),
            };
            // The gate decides whether this is worth a bubble: the app's own
            // `desktop` switch, the window's focus, and the dedup window.
            notify::desktop(
                kind,
                &run.title,
                &body,
                self.window_focused,
                &preferences,
                &mut self.notice_dedup,
            );
            fresh.push(Notice {
                id: 0,
                kind,
                title: run.title.clone(),
                body,
                key: run.key.clone(),
            });
        }
        self.announced = next
            .runs()
            .map(|run| (run.key.clone(), (run.status, run.question.is_some())))
            .collect();
        for notice in fresh {
            self.push_notice(notice, cx);
        }
    }

    /// Show one notice and keep the newest few.
    ///
    /// Notices stay until someone opens or dismisses them (or newer notices
    /// rotate them out): an attention event must not disappear on a timer
    /// while its person is reading it (WCAG 2.2.1). The cap keeps the corner
    /// from becoming a log.
    fn push_notice(&mut self, mut notice: Notice, cx: &mut Context<Self>) {
        self.next_notice = self.next_notice.wrapping_add(1);
        notice.id = self.next_notice;
        self.notices.push(notice);
        while self.notices.len() > 3 {
            self.notices.remove(0);
        }
        cx.notify();
    }

    fn dismiss_notice(&mut self, id: u64, cx: &mut Context<Self>) {
        self.notices.retain(|notice| notice.id != id);
        cx.notify();
    }

    /// Open the run a New run form just wrote, once the scan holds it.
    ///
    /// A create writes the issue folder and asks for a scan; the folder is not
    /// a run until that scan reads it. The key is taken whatever happens, so a
    /// create that a racing scan missed does not reopen a later run by
    /// accident: the row is on the board on the next tick either way.
    fn select_pending_run(&mut self, cx: &mut Context<Self>) {
        let Some(key) = self.pending_run.take() else {
            return;
        };
        if self.snapshot.find(&key).is_none() {
            return;
        }
        // A created run opens like any other: push the view the create left.
        self.push_history();
        self.selected_repo = Some(key.repo.clone());
        self.scope_cursor = Some(key.repo.clone());
        self.cursor = Some(key.clone());
        self.selected_run = Some(key);
        self.section = Section::Runs;
        self.screen = Some(Screen::Run);
        self.sync_selected_tab();
        self.run_ui.reset();
        cx.notify();
    }

    /// Copy the host's in-memory snapshot every [`host::POLL_INTERVAL`]. This
    /// is a memory copy, not a scan: the filesystem stays on
    /// [`store::POLL_INTERVAL`], and a frame never reads either.
    fn start_host_poll(&mut self, cx: &mut Context<Self>) {
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(host::POLL_INTERVAL).await;
                if this
                    .update(cx, |this, cx| {
                        let next = this.host.snapshot();
                        this.adopt_host_snapshot(next, cx);
                    })
                    .is_err()
                {
                    break;
                }
            }
        })
        .detach();
    }

    /// Adopt a host snapshot only when it differs, the same rule the file scan
    /// follows: an unchanged tick keeps the frame.
    fn adopt_host_snapshot(&mut self, next: HostSnapshot, cx: &mut Context<Self>) {
        if self.host_snapshot == next {
            return;
        }
        self.host_snapshot = next;
        self.refresh_screens(None, cx);
        cx.notify();
    }

    /// Keep the pure [`ViewState`]'s session tab in step with the strip. A
    /// repository or Settings screen is not a run tab and leaves the last Run
    /// tab in place.
    fn sync_selected_tab(&mut self) {
        if let Some(tab) = self.run_tab() {
            self.view_state.set_selected_tab(tab);
        }
    }

    /// The durable last view, built from the window's validated navigation
    /// state. Session-only fields (query, per-run selections, scroll, list
    /// visibility, settings group) are deliberately left out.
    fn last_view(&self) -> LastView {
        let tab = self
            .run_tab()
            .unwrap_or_else(|| self.view_state.selected_tab());
        LastView {
            section: self.section.key().to_owned(),
            repo: self.selected_repo.clone(),
            run: self.selected_run.as_ref().map(|key| LastRunView {
                repo: key.repo.clone(),
                id: key.id.clone(),
                tab: tab.key().to_owned(),
            }),
            filter: if self.attention_first {
                "attention-first".to_owned()
            } else {
                self.filter.key().to_owned()
            },
        }
    }

    /// Write the last view to settings only when it changed. Called from the
    /// navigation seams, never from a render frame.
    pub(crate) fn persist_last_view(&mut self) {
        let view = self.last_view();
        if self.settings.last_view.as_ref() == Some(&view) {
            return;
        }
        self.settings.last_view = Some(view.clone());
        store::Settings::update(|saved| saved.last_view = Some(view));
    }

    /// Reopen the remembered view at launch, validating what the configured
    /// repositories already know. The first scan's `reconcile_selection`
    /// catches up what only the scan can validate: a run or repository that
    /// disappeared falls back to the board with the saved lens and scope.
    fn restore_last_view(&mut self) {
        let Some(saved) = self.settings.last_view.clone() else {
            return;
        };
        let section = match saved.section.as_str() {
            "runs" => Section::Runs,
            "repos" => Section::Repos,
            "settings" => Section::Settings,
            _ => Section::Runs,
        };
        let configured = |path: &Path| self.settings.repos.iter().any(|known| known == path);
        let repo = saved.repo.as_ref().filter(|path| configured(path)).cloned();
        let (filter, attention_first) = match saved.filter.as_str() {
            "attention-first" => (RunFilter::All, true),
            key => match RunFilter::ALL
                .into_iter()
                .find(|filter| filter.key() == key)
            {
                Some(filter) => (filter, false),
                None => (RunFilter::All, true),
            },
        };
        self.section = section;
        self.selected_repo = repo.clone();
        self.scope_cursor = repo;
        self.filter = filter;
        self.attention_first = attention_first;
        let mut restored_run = false;
        if let Some(run) = saved.run
            && !run.id.trim().is_empty()
            && configured(&run.repo)
        {
            let tab = RunTab::ALL
                .into_iter()
                .find(|tab| tab.key() == run.tab)
                .unwrap_or(RunTab::Run);
            self.selected_run = Some(RunKey {
                repo: run.repo,
                id: run.id,
            });
            self.cursor = self.selected_run.clone();
            self.view_state.set_selected_tab(tab);
            if section == Section::Runs {
                self.screen = Some(tab.screen());
            }
            restored_run = true;
        }
        match section {
            Section::Runs => {
                if !restored_run {
                    self.screen = None;
                }
            }
            Section::Repos => {
                self.screen = Some(Screen::RepoFlows);
                self.flow_route = None;
            }
            Section::Settings => {
                self.screen = Some(Screen::Settings);
                self.settings_group = SettingsGroup::default();
            }
        }
    }

    /// The view the window is showing, as Back remembers it.
    fn capture_view(&self) -> ViewSnapshot {
        ViewSnapshot {
            section: self.section,
            selected_run: self.selected_run.clone(),
            screen: self.screen,
            run_tab: self.run_tab(),
            selected_repo: self.selected_repo.clone(),
            flow_route: self.flow_route.clone(),
            template_pin: self.template_pin.clone(),
            filter: self.filter,
            attention_first: self.attention_first,
            query: self.query.clone(),
            list_hidden: self.list_hidden,
            list_narrow_override: self.list_narrow_override,
            view_state: self.view_state.clone(),
            // The New run page is a route in the detail pane; the Open brief
            // dialog is an overlay on the Run tab. Both carry an identity so
            // navigation cannot confuse either with the plain view beneath it.
            overlay: self
                .new_run
                .as_ref()
                .map(|_| crate::ui::new_run::NEW_RUN_OVERLAY)
                .or_else(|| self.add_repo.is_some().then_some(ADD_REPO_OVERLAY))
                .or_else(|| self.run_ui.brief.is_some().then_some("open-brief"))
                .or_else(|| {
                    self.run_ui
                        .review_modal
                        .is_some()
                        .then_some(REVIEW_CONFIRM_OVERLAY)
                }),
            board_scroll: self.board_scroll.offset(),
            run_scroll: self.run_scroll.offset(),
            documents_scroll: self.screens.documents_scroll(),
        }
    }

    /// Record the current view as the one a Back press returns to.
    ///
    /// Consecutive duplicates collapse inside [`History`], and scrolling alone
    /// changes no field [`ViewSnapshot`] compares. Call this before mutating
    /// the view, from the navigation entry points only; typing in search,
    /// changing the filter and scrolling never do.
    pub(crate) fn push_history(&mut self) {
        self.history.push(self.capture_view());
        // Any navigation leaves the transient Run statuses popover closed.
        self.status.open = false;
    }

    /// Select one step of the open run, pushing the view being left so Back
    /// returns to the previous selection. Selecting the already-stored step is
    /// not navigation and adds no entry.
    pub(crate) fn select_run_step(&mut self, step: impl Into<String>, cx: &mut Context<Self>) {
        let Some(key) = self.selected_run.clone() else {
            return;
        };
        let step = step.into();
        if self.view_state.selected_step(&key) == Some(step.as_str()) {
            return;
        }
        self.push_history();
        self.view_state.select_step(&key, step);
        cx.notify();
    }

    /// A step click in the Steps rail: the Run tab shows the step's record,
    /// so it opens there, selects the step and, for a per-task step, the task
    /// the click names — or the lane the step is working on (running), else
    /// the task the step already resolved to. A real move pushes one history
    /// entry; reselecting the same step and task is not navigation.
    pub(crate) fn select_rail_step(
        &mut self,
        step: impl Into<String>,
        task: Option<u32>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(key) = self.selected_run.clone() else {
            return;
        };
        let step = step.into();
        let (resolved_task, running_task, lanes_folded) = {
            let Some(run) = self.snapshot.find(&key) else {
                return;
            };
            let step_view = run.steps.iter().find(|view| view.id == step);
            let (current_step, current_task) = run.current_step_and_task();
            let current = (current_step == step).then_some(current_task).flatten();
            let lane_tasks: Vec<u32> = step_view
                .map(|view| view.lanes.iter().map(|lane| lane.number).collect())
                .unwrap_or_default();
            let resolved = self
                .view_state
                .resolve_step_task(&key, &step, lane_tasks, current);
            let running = step_view.and_then(|view| {
                view.lanes
                    .iter()
                    .find(|lane| lane.state == StepState::Running)
                    .map(|lane| lane.number)
            });
            // A click on a per-task step is a request to see that step: its
            // folded task lanes open with it, so the row is enough and the
            // chevron is only needed to fold them again.
            let folded = step_view.is_some_and(|view| {
                view.per_task
                    && !view.lanes.is_empty()
                    && !self.view_state.step_lanes_open(
                        &key,
                        &view.id,
                        run_rail::lanes_open_by_default(view),
                    )
            });
            (resolved, running, folded)
        };
        let task = task.or(running_task);
        let target_open = self.section == Section::Runs && self.run_tab() == Some(RunTab::Run);
        let same_step = self.view_state.selected_step(&key) == Some(step.as_str());
        let same_task = task.is_none_or(|task| resolved_task == Some(task));
        if target_open && same_step && same_task {
            if lanes_folded {
                self.view_state.set_step_lanes(&key, step, true);
                cx.notify();
            }
            return;
        }
        if target_open {
            self.push_history();
        } else {
            self.open_run_tab(RunTab::Run, window, cx);
        }
        self.view_state.select_step(&key, step.clone());
        if let Some(task) = task {
            self.view_state
                .select_task_for_step(&key, step.clone(), task);
        }
        if lanes_folded {
            self.view_state.set_step_lanes(&key, step, true);
        }
        cx.notify();
    }

    /// Select a task inside a per-task step's record task selector, pushing
    /// the view being left so Back returns to the previous selection. A task
    /// that is already the resolved selection for that step is not navigation.
    pub(crate) fn select_run_record_task(
        &mut self,
        step: impl Into<String>,
        task: u32,
        cx: &mut Context<Self>,
    ) {
        let Some(key) = self.selected_run.clone() else {
            return;
        };
        let step = step.into();
        let resolved = {
            let Some(run) = self.snapshot.find(&key) else {
                return;
            };
            let (current_step, current_task) = run.current_step_and_task();
            let current = (current_step == step).then_some(current_task).flatten();
            self.view_state.resolve_step_task(
                &key,
                &step,
                run.task_rows.iter().map(|task| task.number),
                current,
            )
        };
        if resolved == Some(task) {
            return;
        }
        self.push_history();
        self.view_state.select_task_for_step(&key, step, task);
        cx.notify();
    }

    /// Expand or collapse one changed file's inline diff in the selected-step
    /// record. The expansion lives in the foundation view state, and choosing
    /// a file is navigation: the view being left is pushed so Back restores
    /// the expansion the person had before.
    pub(crate) fn toggle_run_record_file(
        &mut self,
        path: impl Into<String>,
        cx: &mut Context<Self>,
    ) {
        let Some(key) = self.selected_run.clone() else {
            return;
        };
        self.push_history();
        self.view_state.toggle_file(&key, path);
        cx.notify();
    }

    /// Select a task on the Changes desk, pushing the view being left so Back
    /// returns to the previous selection. Selecting the already-stored task is
    /// not navigation and adds no entry.
    pub(crate) fn select_changes_task(&mut self, task: u32, cx: &mut Context<Self>) {
        let Some(key) = self.selected_run.clone() else {
            return;
        };
        if self.view_state.selected_task(&key) == Some(task) {
            return;
        }
        self.push_history();
        self.view_state.select_task(&key, task);
        cx.notify();
    }

    /// Select a branch file on the Changes desk, pushing the view being left.
    /// Reselecting the stored file adds no entry.
    pub(crate) fn select_changes_file(&mut self, path: impl Into<String>, cx: &mut Context<Self>) {
        let Some(key) = self.selected_run.clone() else {
            return;
        };
        let path = path.into();
        if self.view_state.selected_file(&key) == Some(path.as_str()) {
            return;
        }
        self.push_history();
        self.view_state.select_file(&key, path);
        cx.notify();
    }

    /// Record the file the Changes desk resolved to (its default or a restored
    /// selection) so later history snapshots capture it. This is not a click
    /// and pushes no history entry.
    pub(crate) fn note_changes_file(&mut self, path: impl Into<String>, cx: &mut Context<Self>) {
        let Some(key) = self.selected_run.clone() else {
            return;
        };
        let path = path.into();
        if self.view_state.selected_file(&key) == Some(path.as_str()) {
            return;
        }
        self.view_state.select_file(&key, path);
        cx.notify();
    }

    /// Open the Changes tab with one task and (when given) one file selected,
    /// as the Run record's changed-file controls do. The whole move is one
    /// history step: Back returns to the Run record where it was.
    pub(crate) fn open_run_changes(
        &mut self,
        task: u32,
        file: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(key) = self.selected_run.clone() else {
            return;
        };
        let same = self.section == Section::Runs
            && self.screen == Some(Screen::Changes)
            && self.view_state.selected_task(&key) == Some(task)
            && file
                .as_deref()
                .is_none_or(|file| self.view_state.selected_file(&key) == Some(file));
        if same {
            return;
        }
        self.push_history();
        self.view_state.select_task(&key, task);
        if let Some(file) = file {
            self.view_state.select_file(&key, file);
        }
        if self.section != Section::Runs {
            self.section = Section::Runs;
        }
        self.open_screen(Some(Screen::Changes), window, cx);
        cx.notify();
    }

    /// Return to the newest pushed view, consuming exactly one entry, or do
    /// nothing when the stack is empty (Back is then disabled). An overlay's
    /// close path calls this same pop/consume seam.
    pub(crate) fn go_back(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.flow_guard_blocks(FlowGuardAction::GoBack, window, cx) {
            return;
        }
        self.go_back_now(window, cx);
    }

    /// Pop one history entry without the flow-editor guard.
    fn go_back_now(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        // Back leaves the run pane like any other navigation: a dirty triage
        // draft asks before the view that owns it is dropped.
        if self.triage_guard_dirty_for(TriagePendingAction::GoBack, cx) {
            return;
        }
        let Some(saved) = self.history.back() else {
            return;
        };
        self.apply_view(saved, window, cx);
    }

    /// Restore one captured view exactly: its section, run, screen/tab, scope,
    /// filter, query, list visibility, per-run selections, rail state and the
    /// board/run scroll offsets.
    fn apply_view(&mut self, saved: ViewSnapshot, window: &mut Window, cx: &mut Context<Self>) {
        let previous_run = self.selected_run.clone();
        self.status.open = false;
        // Back/Cancel/Esc all restore through history; a restored view is
        // never the page, which owns a form that cannot be recreated from a
        // snapshot.
        self.new_run = None;
        self.add_repo = None;
        self.pending_added_repo = None;
        self.section = saved.section;
        self.selected_run = saved.selected_run;
        self.screen = saved.screen.or_else(|| {
            (saved.section == Section::Runs)
                .then(|| saved.run_tab.map(RunTab::screen))
                .flatten()
        });
        self.selected_repo = saved.selected_repo;
        self.flow_route = saved.flow_route;
        self.template_pin = saved.template_pin;
        self.scope_cursor = self.selected_repo.clone();
        self.filter = saved.filter;
        self.attention_first = saved.attention_first;
        self.query = saved.query;
        self.list_hidden = saved.list_hidden;
        self.list_narrow_override = saved.list_narrow_override;
        self.view_state = saved.view_state;
        self.board_scroll.set_offset(saved.board_scroll);
        self.run_scroll.set_offset(saved.run_scroll);
        self.screens
            .restore_documents_scroll(saved.documents_scroll, cx);
        self.sync_search_field(window, cx);
        if self.selected_run != previous_run {
            self.run_ui.reset();
            self.answer_field
                .update(cx, |state, cx| state.set_value("", window, cx));
            self.answer_area
                .update(cx, |state, cx| state.set_value("", window, cx));
        }
        // A brief is part of the view the Back stack restores: leaving a
        // saved view with no overlay closes it, and a saved view that held
        // one reopens the brief for the restored run's open question.
        if saved.overlay == Some("open-brief") {
            if self.run_ui.brief.is_none() {
                self.restore_brief(window, cx);
            }
        } else {
            self.run_ui.brief = None;
        }
        // The shared confirmation is an overlay on the saved view: leaving a
        // view with no confirmation closes it, and a saved view that held one
        // keeps the modal it still has (the dialog cannot be rebuilt from the
        // snapshot's key alone, and effectful navigation never happens under
        // it).
        if saved.overlay != Some(REVIEW_CONFIRM_OVERLAY) {
            self.run_ui.review_modal = None;
        }
        self.refresh_screens(Some(&mut *window), cx);
        self.focus_screen(window, cx);
        if self.run_ui.brief.is_some() {
            window.focus(&self.brief_focus, cx);
        }
        if self.run_ui.review_modal.is_some() {
            window.focus(&self.review_modal_focus, cx);
        }
        self.persist_last_view();
        cx.notify();
    }

    /// Put the keyboard where the detail can receive it: the run body on the
    /// Run tab, the board when no run is open, and the detail wrapper itself
    /// for the run's other screens (which track no focus handle of their own
    /// until the Run workspace's tabs do).
    pub(crate) fn focus_screen(&self, window: &mut Window, cx: &mut Context<Self>) {
        if self.section == Section::Runs {
            match self.screen {
                Some(Screen::Run) => window.focus(&self.run_focus, cx),
                None => window.focus(&self.board_focus, cx),
                _ => window.focus(&self.detail_focus, cx),
            }
        } else {
            window.focus(&self.board_focus, cx);
        }
    }

    /// Whether the Runs board is what the detail pane is showing. Only the
    /// board (plus the Repos and Settings wrappers) tracks `board_focus`; the
    /// open run panes and New run page track `run_focus` or `detail_focus`.
    fn detail_shows_board(&self) -> bool {
        self.section != Section::Runs
            || (self.new_run.is_none()
                && !(self.run_tab().is_some()
                    && self
                        .selected_run
                        .as_ref()
                        .is_some_and(|key| self.snapshot.find(key).is_some())))
    }

    /// Focus the open run's screen surface, or `board_focus` when the board
    /// (or a non-Runs section detail wrapper) is actually on screen.
    fn focus_detail_target(&self, window: &mut Window, cx: &mut Context<Self>) {
        if self.detail_shows_board() {
            window.focus(&self.board_focus, cx);
        } else {
            self.focus_screen(window, cx);
        }
    }

    /// Show `screen` for the selected run, or `None` for the board. The screen
    /// is told which run it shows on the way in, so it never renders stale.
    pub(crate) fn open_screen(
        &mut self,
        screen: Option<Screen>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.status.open = false;
        self.screen = screen;
        self.sync_selected_tab();
        self.refresh_screens(Some(&mut *window), cx);
        // The field's text follows the window's query: a section change resets
        // it (see `open_section`), and the field must not keep the old words.
        self.sync_search_field(window, cx);
        self.focus_screen(window, cx);
        self.persist_last_view();
        cx.notify();
    }

    /// Open one of the rail's sections. The section decides what the detail can
    /// show: Runs keeps whatever run tab was open, Repos opens its one
    /// repository screen, Settings shows its groups and the About page among
    /// them.
    pub(crate) fn open_section(
        &mut self,
        section: Section,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.flow_guard_blocks(FlowGuardAction::OpenSection(section), window, cx) {
            return;
        }
        self.open_section_now(section, window, cx);
    }

    /// Open a section without the flow-editor guard.
    fn open_section_now(&mut self, section: Section, window: &mut Window, cx: &mut Context<Self>) {
        if self.section == section {
            // Settings' About page takes the section's whole width, so the
            // group list it was opened from is not on screen; the rail's own
            // Settings item is the way back to it.
            if section == Section::Settings && self.settings_group == SettingsGroup::About {
                self.settings_group = SettingsGroup::default();
                cx.notify();
            }
            // The Add repository page keeps its path field focused while the
            // section is already Repos.
            if section == Section::Repos {
                if let Some(page) = self.add_repo.clone() {
                    page.update(cx, |page, cx| page.focus_path(window, cx));
                    return;
                }
                // Opening Repos again lands on its flow view, not on a Flow
                // detail or editor route left open from the last visit.
                if self.screen != Some(Screen::RepoFlows) {
                    self.push_history();
                    self.flow_route = None;
                    self.open_screen(Some(Screen::RepoFlows), window, cx);
                    return;
                }
            }
            self.focus_detail_target(window, cx);
            return;
        }
        // Leaving the Runs section abandons an open New run page. The page's
        // entry on the Back stack is the view it replaced, so clearing the
        // form before the section push keeps Back restoring that view.
        self.new_run = None;
        // The Add repository page is discarded when its section is left,
        // matching the New run form: Back restores the view the page replaced.
        self.add_repo = None;
        self.push_history();
        // The title-bar query is one filter for the section on screen, never a
        // second section's: a section change resets it. The push above has
        // already captured the old section's query, so Back restores that
        // view's query and its filtered view; the arriving section starts
        // unfiltered instead of inheriting words that mean something else.
        self.query.clear();
        self.section = section;
        if section != Section::Repos {
            // The flow route belongs to the Repos section; the snapshot pushed
            // above still carries it for Back to restore.
            self.flow_route = None;
        }
        if section == Section::Settings && self.settings_group == SettingsGroup::About {
            // entering Settings from another section opens on its groups, not
            // on the About page it was left on
            self.settings_group = SettingsGroup::default();
        }
        let screen = match section {
            // Returning to Runs with a run still open restores the last Run
            // tab the session held; the pure ViewState keeps it while another
            // section's screen is showing.
            Section::Runs => {
                if let Some(tab) = self.run_tab() {
                    Some(tab.screen())
                } else if self.selected_run.is_some() {
                    Some(self.view_state.selected_tab().screen())
                } else {
                    None
                }
            }
            // Repos opens the repository flow view; Flow detail and the
            // flow-scoped editor are reached from a card and carry their own
            // flow route.
            Section::Repos => {
                self.flow_route = None;
                Some(Screen::RepoFlows)
            }
            Section::Settings => Some(Screen::Settings),
        };
        self.open_screen(screen, window, cx);
    }

    /// The run's open tab, when the detail is showing one of the three run
    /// screens.
    pub(crate) fn run_tab(&self) -> Option<RunTab> {
        self.screen.and_then(RunTab::from_screen)
    }

    /// Open one of the run's three tabs, opening the run itself when none is.
    pub(crate) fn open_run_tab(
        &mut self,
        tab: RunTab,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let same = self.section == Section::Runs && self.screen == Some(tab.screen());
        if !same {
            self.push_history();
        }
        if self.section != Section::Runs {
            self.section = Section::Runs;
        }
        self.open_screen(Some(tab.screen()), window, cx);
    }

    /// Open the open run's repository in Repos' existing Workflow editor.
    ///
    /// The Run rail's Template action is the one caller: it leaves the run and
    /// opens the repository flow matching the run's workflow name when one
    /// exists, otherwise the repository's default flow. The view being left —
    /// the run, its rail view and its selected step — is pushed for Back.
    pub(crate) fn open_run_template(
        &mut self,
        repo: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.flow_guard_blocks(FlowGuardAction::OpenRunTemplate(repo.clone()), window, cx) {
            return;
        }
        self.open_run_template_now(repo, window, cx);
    }

    /// Open the run's repository flow in the editor without the guard.
    fn open_run_template_now(
        &mut self,
        repo: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.new_run = None;
        self.add_repo = None;
        self.push_history();
        self.section = Section::Repos;
        self.flow_route = self.template_flow_route(&repo);
        // Remember what the run pinned before the route changes, so the
        // repository editor can show the revision mismatch (or say the run's
        // flow is gone and which default is shown). The pinned copy itself is
        // never edited.
        self.template_pin = self.template_pin_for(&repo);
        self.adopt_repo(Some(repo), cx);
        self.open_screen(Some(Screen::Workflow), window, cx);
    }

    /// What the open run pinned, for the repository editor its **Template**
    /// hand-off opens. The pinned copy is read from the issue folder, never
    /// written; the run's recorded revision is preferred over the file's.
    fn template_pin_for(&self, repo: &Path) -> Option<crate::ui::screens::workflow::TemplatePin> {
        let run = self
            .selected_run
            .as_ref()
            .and_then(|key| self.snapshot.find(key))?;
        let run_workflow = run.workflow.trim().to_owned();
        let run_flow_name = run_workflow_name(&run.workflow)
            .or_else(|| run.graph.as_ref().map(|graph| graph.name.clone()))
            .filter(|name| !name.is_empty() && name != "—");
        let pin_path = warp_flow_core::layout::pinned_workflow(&run.dir);
        let (pinned, pinned_note) = if pin_path.is_file() {
            match warp_flow_core::graph::Workflow::read(&pin_path) {
                Ok(graph) => (Some(graph), None),
                Err(error) => (
                    None,
                    Some(format!(
                        "the pinned workflow.toml could not be read: {error}"
                    )),
                ),
            }
        } else {
            (None, Some("the run has no pinned workflow.toml".to_owned()))
        };
        let pinned_revision = run_workflow_revision(&run.workflow)
            .or_else(|| pinned.as_ref().map(|graph| graph.revision));
        let matched_flow = self.template_flow_route(repo).is_some();
        let shown_identity = self.snapshot.repo(repo).and_then(|view| {
            if matched_flow {
                let route = self.template_flow_route(repo)?;
                view.flows
                    .iter()
                    .find(|flow| flow.path == route.path)
                    .map(|flow| flow.label())
            } else {
                view.flows
                    .iter()
                    .find(|flow| flow.source == crate::store::FlowSource::Legacy)
                    .or_else(|| (view.flows.len() == 1).then(|| &view.flows[0]))
                    .map(|flow| flow.label())
            }
        });
        Some(crate::ui::screens::workflow::TemplatePin {
            run_workflow,
            run_flow_name,
            pinned_revision,
            pinned,
            pinned_note,
            matched_flow,
            shown_identity,
        })
    }

    /// The repository flow the open run's Template action should edit: the
    /// flow whose identity matches the run's recorded workflow name, else the
    /// repository default (the existing legacy behavior).
    fn template_flow_route(&self, repo: &Path) -> Option<FlowRoute> {
        let run = self
            .selected_run
            .as_ref()
            .and_then(|key| self.snapshot.find(key))?;
        let name = run_workflow_name(&run.workflow)
            .or_else(|| run.graph.as_ref().map(|graph| graph.name.clone()))
            .filter(|name| !name.is_empty() && name != "—")?;
        let flow = self
            .snapshot
            .repo(repo)?
            .flows
            .iter()
            .find(|flow| flow_matches_name(flow, &name))?
            .clone();
        let flow_ref = flow.flow_ref()?;
        Some(FlowRoute {
            repo: repo.to_path_buf(),
            flow: Some(flow_ref),
            path: flow.path,
        })
    }

    /// Open one document of the run's issue folder in the Documents tab.
    ///
    /// A control that names a file — an attempt's "View log", a session's
    /// "Read" — lands on that file, not on whichever tab the screen last
    /// showed. The screen selects it once its folder read has the tab; a read
    /// that is still in flight keeps the request until it lands.
    pub(crate) fn open_artifact(
        &mut self,
        path: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let already_documents =
            self.section == Section::Runs && self.screen == Some(Screen::Documents);
        let key = self.selected_run.clone();
        self.open_run_tab(RunTab::Documents, window, cx);
        if let Some(key) = key {
            let current = self
                .view_state
                .selected_document(&key)
                .map(Path::to_path_buf)
                .or_else(|| self.screens.active_document(cx));
            if already_documents && current.as_deref() != Some(path.as_path()) {
                self.push_history();
            }
            self.view_state.select_document(&key, path.clone());
        }
        self.screens.reveal_document(path, cx);
        cx.notify();
    }

    /// The Documents screen selected a real path by a person's action: push
    /// the view being left and remember the selection for Back and polls.
    pub(crate) fn document_selected(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        if self.section != Section::Runs || self.screen != Some(Screen::Documents) {
            return;
        }
        let Some(key) = self.selected_run.clone() else {
            return;
        };
        if self.view_state.selected_document(&key) == Some(path.as_path()) {
            return;
        }
        self.push_history();
        self.view_state.select_document(&key, path);
        cx.notify();
    }

    /// The Documents screen resolved its active real path (the first entry, a
    /// reveal landing, or a fallback): remember it without pushing history.
    pub(crate) fn document_resolved(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        let Some(key) = self.selected_run.clone() else {
            return;
        };
        if self.view_state.selected_document(&key) == Some(path.as_path()) {
            return;
        }
        self.view_state.select_document(&key, path);
        cx.notify();
    }

    /// Fold the list pane away, or bring it back: the title bar's toggle and
    /// `Ctrl+\`.
    ///
    /// The list's own focus leaves the tree with the list, so hiding it while
    /// the list is focused parks the focus on the detail — which is always
    /// there — and the same key brings the list back. Showing the list hands
    /// the focus straight back.
    pub(crate) fn toggle_list(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.auto_folds_list(window) {
            let hidden = self.list_effectively_hidden(window);
            self.list_narrow_override = Some(!hidden);
        } else {
            self.list_hidden = !self.list_hidden;
            self.list_narrow_override = None;
        }
        // Below the Runs auto-fold threshold the preference can change while
        // the list stays out of the tree; only move focus to a pane that is
        // actually drawn.
        let visible = !self.list_effectively_hidden(window);
        if !visible {
            if self.runs_list_focus.is_focused(window) {
                self.focus_screen(window, cx);
            }
        } else if self.detail_focus.is_focused(window) {
            window.focus(&self.runs_list_focus, cx);
        }
        cx.notify();
    }

    /// The list pane's width for the current section: a saved manual drag
    /// width when there is one, else the 360 Runs default or the shell's 432.
    /// While a drag is in flight the live pointer width wins until release
    /// saves it.
    fn effective_list_width(&self) -> f32 {
        if self.list_resizing {
            return shell::clamp_list_width(self.list_width);
        }
        self.settings
            .list_width
            .map_or_else(|| default_list_width(self.section), shell::clamp_list_width)
    }

    /// Whether the window width folds the Runs list away on its own. Only the
    /// Runs scope list auto-folds; the empty-repositories stand-in is not that
    /// list and stays available to add the first repository.
    fn auto_folds_list(&self, window: &Window) -> bool {
        self.section == Section::Runs
            && !self.settings.repos.is_empty()
            && f32::from(window.bounds().size.width) < theme::AUTO_FOLD_WIDTH
    }

    /// Whether the list pane is effectively hidden in this frame: the person's
    /// toggle preference or the Runs list's auto-fold. The preference itself is
    /// never changed by the fold.
    pub(crate) fn list_effectively_hidden(&self, window: &Window) -> bool {
        if self.auto_folds_list(window) {
            self.list_narrow_override.unwrap_or(true)
        } else {
            self.list_hidden
        }
    }

    /// Move the list edge to the pointer's window position while its drag is
    /// in flight. The list starts after the rail, so the pane's width is the
    /// pointer's position less the rail.
    fn drag_list_edge(&mut self, pointer_x: f32, cx: &mut Context<Self>) {
        let rail = shell::scaled(shell::RAIL_WIDTH);
        self.list_width = shell::clamp_list_width(pointer_x - rail);
        cx.notify();
    }

    /// Release the list drag: the live width becomes the saved manual override,
    /// so it persists and overrides the section defaults.
    fn finish_list_resize(&mut self, cx: &mut Context<Self>) {
        if !self.list_resizing {
            return;
        }
        self.list_resizing = false;
        self.settings.list_width = Some(self.list_width);
        let width = self.list_width;
        store::Settings::update(|saved| saved.list_width = Some(width));
        cx.notify();
    }

    /// While the list edge is dragged, one transparent surface over the window
    /// takes the pointer moves and the release. The resize bar itself occludes
    /// the mouse and moves under the pointer, so a release over it would never
    /// reach the window's own listener and the width would not be saved.
    fn render_list_drag_overlay(&self, cx: &mut Context<Self>) -> AnyElement {
        div()
            .id("flow-list-drag")
            .debug_selector(|| "flow-list-drag".into())
            .absolute()
            .top_0()
            .left_0()
            .right_0()
            .bottom_0()
            .cursor_col_resize()
            .occlude()
            .on_mouse_move(cx.listener(|this, event: &gpui::MouseMoveEvent, _, cx| {
                if this.list_resizing {
                    this.drag_list_edge(f32::from(event.position.x), cx);
                }
            }))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| this.finish_list_resize(cx)),
            )
            .into_any_element()
    }

    /// The `Ctrl+\` binding's handler: the same act the title bar's toggle
    /// takes, so the tooltip, the title bar and the key cannot disagree.
    fn toggle_list_action(&mut self, _: &ToggleList, window: &mut Window, cx: &mut Context<Self>) {
        self.toggle_list(window, cx);
    }

    /// Focus and select the title-bar search field. Every section has an
    /// active search; a blocking New run form, the Add repository page and
    /// the inline flow composer keep the keyboard.
    pub(crate) fn focus_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.search_active()
            || self.new_run.is_some()
            || self.add_repo.is_some()
            || self.composer_owns_keyboard(cx)
        {
            return;
        }
        window.focus(&self.search_focus, cx);
        let field = self.search_field.clone();
        field.update(cx, |state, cx| state.select_all(window, cx));
        cx.notify();
    }

    /// Whether the repository flow view's inline composer currently owns the
    /// keyboard (its prompt field is open in the detail pane).
    fn composer_owns_keyboard(&self, cx: &gpui::App) -> bool {
        self.section == Section::Repos
            && self.screen == Some(Screen::RepoFlows)
            && self
                .screens
                .repo_flows_for_probe()
                .is_some_and(|view| view.read(cx).composer_open())
    }

    /// The `Ctrl/Cmd+K` binding's handler: the same focus/select the field's
    /// shortcut promises.
    fn focus_search_action(
        &mut self,
        _: &FocusSearch,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.palette.open || self.palette.confirm.is_some() {
            self.close_palette(window, cx);
        }
        self.focus_search(window, cx);
    }

    /// The `Alt+←` binding's handler: the same pop the title bar's Back takes.
    fn back_action(&mut self, _: &Back, window: &mut Window, cx: &mut Context<Self>) {
        if self.palette.confirm.is_some() {
            self.cancel_palette_confirm(window, cx);
            return;
        }
        if self.palette.open {
            self.close_palette(window, cx);
            return;
        }
        self.go_back(window, cx);
    }

    /// `Ctrl+1`: the Runs section, through the same seam the rail uses.
    fn open_runs_action(&mut self, _: &OpenRuns, window: &mut Window, cx: &mut Context<Self>) {
        if self.palette.open || self.palette.confirm.is_some() {
            self.close_palette(window, cx);
        }
        self.open_section(Section::Runs, window, cx);
    }

    /// `Ctrl+2`: the Repos section.
    fn open_repos_action(&mut self, _: &OpenRepos, window: &mut Window, cx: &mut Context<Self>) {
        if self.palette.open || self.palette.confirm.is_some() {
            self.close_palette(window, cx);
        }
        self.open_section(Section::Repos, window, cx);
    }

    /// `Ctrl+3`: the Settings section.
    fn open_settings_action(
        &mut self,
        _: &OpenSettings,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.palette.open || self.palette.confirm.is_some() {
            self.close_palette(window, cx);
        }
        self.open_section(Section::Settings, window, cx);
    }

    /// `Ctrl/Ctrl+P`: open or close the global command palette.
    fn open_palette_action(
        &mut self,
        _: &OpenPalette,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.toggle_palette(window, cx);
    }

    /// `Ctrl/Cmd+Shift+A`: open or close the contextual action panel.
    fn open_action_panel_action(
        &mut self,
        _: &OpenActionPanel,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.toggle_action_panel(window, cx);
    }

    /// Star or unstar a repository. The Favorites band follows on the next
    /// frame, and the choice survives a restart.
    pub(crate) fn toggle_favorite(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        self.settings.toggle_favorite(&path);
        let favorites = self.settings.favorites.clone();
        store::Settings::update(|saved| saved.favorites = favorites);
        cx.notify();
    }

    /// Set the run column's filter. The design's "Clear filters" is this with
    /// [`RunFilter::All`]. Choosing an ordinary filter also leaves the
    /// Attention First lens: `filter` and `attention_first` are mutually
    /// exclusive, so the trigger always names exactly one view.
    pub(crate) fn set_filter(&mut self, filter: RunFilter, cx: &mut Context<Self>) {
        if self.filter == filter && !self.attention_first {
            return;
        }
        self.filter = filter;
        self.attention_first = false;
        self.reconcile_selection();
        self.persist_last_view();
        cx.notify();
    }

    /// Select or leave the Attention First board lens. Turning it on returns
    /// the ordinary filter to `All`; turning it off leaves `All runs`, the one
    /// step back to the full seven-lane workflow order.
    pub(crate) fn set_attention_first(&mut self, attention_first: bool, cx: &mut Context<Self>) {
        if self.attention_first == attention_first {
            return;
        }
        self.attention_first = attention_first;
        self.filter = RunFilter::All;
        *self.lane_cursor.borrow_mut() = 0;
        self.reconcile_selection();
        self.persist_last_view();
        cx.notify();
    }

    /// Set the title-bar search query. Typing is a view-state change, never a
    /// history step; the snapshot captures the query, so Back restores it.
    pub(crate) fn set_query(&mut self, query: impl Into<String>, cx: &mut Context<Self>) {
        let query = query.into();
        if self.query == query {
            return;
        }
        self.query = query;
        self.reconcile_selection();
        cx.notify();
    }

    /// Keep the title-bar field's text and placeholder in step with the
    /// section and the restored query. `set_value` emits no Change event, so
    /// restoring a captured view cannot write the query back into the window.
    fn sync_search_field(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.sync_search_placeholder(window, cx);
        let query = self.query.clone();
        let field = self.search_field.clone();
        field.update(cx, |state, cx| {
            if state.value().as_ref() != query.as_str() {
                state.set_value(query, window, cx);
            }
        });
    }

    /// Keep the field's placeholder — and with it its accessible name — on
    /// the section the window is showing: Runs, Repos or Settings.
    fn sync_search_placeholder(&self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.search_active() {
            return;
        }
        let placeholder = self.search_placeholder();
        let field = self.search_field.clone();
        field.update(cx, |state, cx| {
            if state.presentation().placeholder().as_ref() != placeholder {
                state.set_placeholder(placeholder, window, cx);
            }
        });
    }

    /// Archive or restore a repository: a reversible hide in the settings,
    /// never a folder delete. The lists leave archived rows out of All.
    pub(crate) fn toggle_archived(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        self.settings.toggle_archived(&path);
        let archived = self.settings.archived.clone();
        store::Settings::update(|saved| saved.archived = archived);
        cx.notify();
    }

    /// The repositories the lists and the global run surfaces count as active:
    /// archived ones stay scanned and are reachable through the Archive chip,
    /// but they do not contribute to All, attention, board rows or status
    /// counts.
    pub(crate) fn active_repos(&self) -> impl Iterator<Item = &store::RepoView> {
        self.snapshot
            .repos
            .iter()
            .filter(|repo| !self.settings.is_archived(&repo.path))
    }

    /// Every run in an active repository.
    pub(crate) fn active_runs(&self) -> impl Iterator<Item = &store::Run> {
        self.active_repos()
            .flat_map(|repo| repo.runs.iter())
            .filter(|run| !run.archived)
    }

    /// The number of runs the global surfaces (All Repos, titlebar and the list
    /// summaries) count; a scoped archived repository keeps its own runs.
    pub(crate) fn active_run_count(&self) -> usize {
        self.active_runs().count()
    }

    /// The one attention reading: the runs of the active (non-archived)
    /// repositories that sit in a lane taking a person. It is the store's one
    /// predicate — `ScopeCounts::attention` is `waiting + blocked` and nothing
    /// else — read over [`FlowApp::active_runs`], which is the same
    /// population [`FlowApp::active_run_count`] counts. The title bar's worded
    /// entry, the rail pip and the OS title all read this, so no surface can
    /// keep a second population beside it.
    #[doc(hidden)]
    pub fn active_attention_count(&self) -> usize {
        Self::attention_count(self.active_runs())
    }

    /// Attention over any run population: exactly the store's predicate, so a
    /// caller cannot spell a second one.
    pub(crate) fn attention_count<'a>(runs: impl Iterator<Item = &'a store::Run>) -> usize {
        store::ScopeCounts::from_runs(runs, 0).attention
    }

    /// Scan now instead of at the next tick: the run column's Refresh and the
    /// repository detail both offer it. The loop keeps running; this only takes
    /// one reading early.
    pub(crate) fn refresh_now(&mut self, cx: &mut Context<Self>) {
        let repos = self.settings.repos.clone();
        if self.set_scanning(true) {
            cx.notify();
        }
        cx.spawn(async move |this, cx| {
            let next = cx
                .background_executor()
                .spawn(async move { store::scan(&repos) })
                .await;
            let _ = this.update(cx, |this, cx| this.adopt_snapshot(next, cx));
        })
        .detach();
    }

    /// Hand the open screen the current reading of its run. Only the screen on
    /// display is refreshed: a screen that is not showing catches up when it is
    /// opened, so a poll never builds five views' worth of state.
    ///
    /// `window` is `Some` on navigation and history restore, where the
    /// repository flow view may need to be built or switched (which focuses the
    /// composer prompt); a scan tick passes `None` and only updates the entities
    /// that already exist.
    fn refresh_screens(&mut self, window: Option<&mut Window>, cx: &mut Context<Self>) {
        let Some(screen) = self.screen else {
            return;
        };
        if screen == Screen::Run {
            return;
        }
        // The repository detail's two tabs belong to the repository, so they are
        // told which repository is in focus and nothing else. The run's own tabs
        // are told which run they read.
        if self.section == Section::Repos {
            let Some(repo) = self.repo_in_focus() else {
                return;
            };
            // a manual gate run is refused while any run of this repository
            // is being driven
            let repo_root = self
                .snapshot
                .repo(&repo)
                .and_then(|view| view.root.clone())
                .unwrap_or_else(|| repo.clone());
            let driving = self
                .host_snapshot
                .active_for(&repo_root)
                .is_some_and(|host_run| host_run.phase.is_driving());
            match screen {
                Screen::RepoFlows => {
                    if let Some(window) = window {
                        self.sync_repo_flows_now(&repo, window, cx);
                    }
                }
                Screen::Workflow => {
                    self.show_workflow_for_repo(&repo, driving, cx);
                    self.refresh_workflow_live_runs(&repo, cx);
                }
                _ => self
                    .screens
                    .show_repo(screen, ScreenRepo { repo, driving }, cx),
            }
            return;
        }
        let Some(run) = self
            .selected_run
            .as_ref()
            .and_then(|key| self.snapshot.find(key))
            .cloned()
        else {
            return;
        };
        if !run.held_result {
            self.run_ui.held_approval_pending = false;
        }
        let driving = self
            .host_snapshot
            .run(&run.dir)
            .is_some_and(|host_run| host_run.phase.is_driving());
        let payload = ScreenRun {
            run: Arc::new(run.clone()),
            repo: run.key.repo.clone(),
            driving,
            read_only: true,
        };
        let selected_document = (screen == Screen::Documents)
            .then(|| {
                self.view_state
                    .selected_document(&run.key)
                    .map(Path::to_path_buf)
            })
            .flatten();
        if screen == Screen::Changes {
            let (task, file) = self.selected_run.as_ref().map_or((None, None), |key| {
                (
                    self.view_state.selected_task(key),
                    self.view_state.selected_file(key).map(str::to_owned),
                )
            });
            self.screens.show_changes(payload, task, file, cx);
        } else if screen == Screen::Documents {
            self.screens.show_documents(payload, selected_document, cx);
        } else if screen == Screen::Settings {
            self.screens.show_settings_run(payload, cx);
        }
    }

    /// Point the flow-scoped editor at the route's exact flow, or at the
    /// repository's default flow when the section is showing the template
    /// hand-off (no route).
    fn show_workflow_for_repo(&mut self, repo: &Path, driving: bool, cx: &mut Context<Self>) {
        let pin = self.template_pin.clone();
        let route = self.flow_route.clone().filter(|route| route.repo == repo);
        let Some(route) = route else {
            self.screens.show_repo(
                Screen::Workflow,
                ScreenRepo {
                    repo: repo.to_path_buf(),
                    driving,
                },
                cx,
            );
            self.screens
                .workflow_for_probe()
                .update(cx, |screen, cx| screen.set_template_pin(pin, cx));
            return;
        };
        // The store's current reading is authoritative; a flow that vanished
        // falls back to the honest missing slot (or the editor's own missing
        // file error for a named flow) rather than a stale graph.
        let current = self.snapshot.repo(repo).and_then(|view| {
            view.flows
                .iter()
                .find(|flow| flow.path == route.path)
                .cloned()
        });
        if let Some(flow) = current {
            self.screens
                .show_workflow_flow_view(repo.to_path_buf(), &flow, cx);
        } else if let Some(flow_ref) = route.flow.clone() {
            self.screens
                .show_workflow_flow(repo.to_path_buf(), flow_ref, cx);
        } else {
            let missing = missing_flow_view(&route, MISSING_FLOW_PROBLEM);
            self.screens
                .show_workflow_flow_view(repo.to_path_buf(), &missing, cx);
        }
        self.screens
            .workflow_for_probe()
            .update(cx, |screen, cx| screen.set_template_pin(pin, cx));
    }

    /// Build or switch the repository flow view for `repo`, subscribing to its
    /// events the first time it is created.
    fn sync_repo_flows_now(&mut self, repo: &Path, window: &mut Window, cx: &mut Context<Self>) {
        let snapshot = self.snapshot.clone();
        let authoring = Arc::clone(&self.authoring);
        let (view, created) = self
            .screens
            .show_repo_flows(&snapshot, repo, authoring, window, cx);
        if created {
            cx.subscribe(&view, |this, _view, event: &RepoFlowsEvent, cx| {
                this.on_repo_flows_event(event, cx);
            })
            .detach();
        }
    }

    /// Update an existing repository flow view from a scan tick. A view for
    /// another repository, or one that does not exist yet, is left for the
    /// render seam that has the window needed to build/switch it.
    fn refresh_repo_flows_view(&mut self, cx: &mut Context<Self>) {
        let Some(repo) = self.repo_in_focus() else {
            return;
        };
        self.screens.refresh_repo_flows(&self.snapshot, &repo, cx);
    }

    /// Make sure the repository flow view entity exists for the rendered
    /// repository. This is the fallback for a repository change or first visit
    /// whose navigation had no window (for example a scan reconciliation).
    fn ensure_repo_flows_for_render(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.section != Section::Repos || self.screen != Some(Screen::RepoFlows) {
            return;
        }
        let Some(repo) = self.repo_in_focus() else {
            return;
        };
        let needs = match self.screens.repo_flows_for_probe() {
            Some(view) => view.read(cx).repo_path() != repo.as_path(),
            None => true,
        };
        if needs {
            self.sync_repo_flows_now(&repo, window, cx);
        }
    }

    /// A repository flow card asked to open Flow detail for that exact flow.
    fn on_repo_flows_event(&mut self, event: &RepoFlowsEvent, cx: &mut Context<Self>) {
        match event {
            RepoFlowsEvent::BackToRepositories => {
                self.pending_nav = Some(PendingNav::BackToRepositories);
                cx.notify();
            }
            RepoFlowsEvent::OpenRun { key } => {
                self.pending_nav = Some(PendingNav::OpenRun { key: key.clone() });
                cx.notify();
            }
            RepoFlowsEvent::OpenFlow { repo, flow, path } => {
                self.pending_nav = Some(PendingNav::OpenFlowEditor {
                    repo: repo.clone(),
                    flow: flow.clone(),
                    path: path.clone(),
                });
                cx.notify();
            }
            RepoFlowsEvent::CreateFirstFlow { repo } => {
                self.pending_nav = Some(PendingNav::CreateFirstFlow { repo: repo.clone() });
                cx.notify();
            }
            RepoFlowsEvent::FlowAdded { .. } => {
                // The composer already wrote the flow through the engine; a
                // prompt scan is what makes its card appear from the store.
                self.refresh_now(cx);
            }
        }
    }

    /// Open the flow-scoped editor for the exact flow a card named.
    pub(crate) fn open_flow_in_editor(
        &mut self,
        repo: PathBuf,
        flow: Option<FlowRef>,
        path: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.flow_guard_blocks(
            FlowGuardAction::OpenFlowEditor {
                repo: repo.clone(),
                flow: flow.clone(),
                path: path.clone(),
            },
            window,
            cx,
        ) {
            return;
        }
        self.open_flow_in_editor_now(repo, flow, path, window, cx);
    }

    /// Open the manual first-flow editor for `repo`: the legacy slot with the
    /// shipped default menu, no Agent session involved.
    pub(crate) fn open_default_menu_editor(
        &mut self,
        repo: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let root = warp_flow_core::worktree::Repo::open(&repo)
            .map(|opened| opened.root)
            .unwrap_or_else(|_| repo.clone());
        let path = warp_flow_core::flows::flow_path(&root, &FlowRef::Legacy);
        self.open_flow_in_editor(repo, Some(FlowRef::Legacy), path, window, cx);
    }

    /// Open the flow-scoped editor without the flow-editor guard.
    fn open_flow_in_editor_now(
        &mut self,
        repo: PathBuf,
        flow: Option<FlowRef>,
        path: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let same = self.section == Section::Repos
            && self.screen == Some(Screen::Workflow)
            && self
                .flow_route
                .as_ref()
                .is_some_and(|route| route.repo == repo && route.path == path);
        if same {
            return;
        }
        self.new_run = None;
        self.push_history();
        self.section = Section::Repos;
        self.selected_repo = Some(repo.clone());
        self.scope_cursor = Some(repo.clone());
        self.flow_route = Some(FlowRoute { repo, flow, path });
        self.template_pin = None;
        self.open_screen(Some(Screen::Workflow), window, cx);
    }

    /// The editor's **Back to flows**: leave the flow-scoped editor for the
    /// repository flow view. When the editor was opened from that view, its
    /// pushed entry is consumed, exactly like a Back; opened from the Run
    /// rail's Template, the flow view becomes a new stop over the editor so
    /// title-bar Back can return.
    pub(crate) fn flow_editor_back(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.flow_guard_blocks(FlowGuardAction::FlowEditorBack, window, cx) {
            return;
        }
        self.flow_editor_back_now(window, cx);
    }

    /// Leave the editor for the flow view without the flow-editor guard.
    fn flow_editor_back_now(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.section != Section::Repos || self.screen != Some(Screen::Workflow) {
            return;
        }
        if let Some(saved) = self.history.back() {
            if saved.section == Section::Repos && saved.screen == Some(Screen::RepoFlows) {
                self.apply_view(saved, window, cx);
                return;
            }
            self.history.push(saved);
        }
        self.push_history();
        self.flow_route = None;
        self.template_pin = None;
        self.open_screen(Some(Screen::RepoFlows), window, cx);
    }

    /// Whether the Repos flow editor currently holds unsaved edits a
    /// navigation would lose.
    fn flow_editor_has_unsaved(&self, cx: &gpui::App) -> bool {
        self.section == Section::Repos
            && self.screen == Some(Screen::Workflow)
            && self
                .screens
                .workflow_for_probe()
                .read(cx)
                .has_unsaved_edits()
    }

    /// Intercept `action` when it would replace a dirty flow editor's working
    /// copy. Returns true when the caller must stop: the guard was opened, or
    /// it is already open. Save/Discard on the guard run the stored action.
    fn flow_guard_blocks(
        &mut self,
        action: FlowGuardAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.flow_guard.is_some() {
            return true;
        }
        if !self.flow_editor_has_unsaved(cx) {
            return false;
        }
        self.open_flow_guard(action, window, cx);
        true
    }

    /// Open the Save / Discard / Cancel guard for `action` and focus it.
    fn open_flow_guard(
        &mut self,
        action: FlowGuardAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.flow_guard_return_focus = window.focused(cx);
        self.flow_guard = Some(FlowGuard {
            action,
            phase: FlowGuardPhase::Asking,
            error: None,
        });
        window.focus(&self.flow_guard_focus, cx);
        cx.notify();
    }

    /// The close path's guard: a dirty editor refuses the window close and
    /// opens the dialog with `CloseWindow` as its continuation.
    fn flow_guard_blocks_close(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if self.flow_guard.is_some() {
            return true;
        }
        if !self.flow_editor_has_unsaved(cx) {
            return false;
        }
        self.open_flow_guard(FlowGuardAction::CloseWindow, window, cx);
        true
    }

    /// Advance a guard whose Save is in flight: a finished save runs the stored
    /// action, a failed one shows the editor's error in the dialog.
    fn advance_flow_guard(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(guard) = self.flow_guard.as_ref() else {
            return;
        };
        if guard.phase != FlowGuardPhase::Saving {
            return;
        }
        let workflow = self.screens.workflow_for_probe();
        let (saving, dirty, error) = {
            let screen = workflow.read(cx);
            (
                screen.save_in_flight(),
                screen.has_unsaved_edits(),
                screen.error_for_probe().map(str::to_owned),
            )
        };
        if saving {
            return;
        }
        if dirty {
            if let Some(guard) = self.flow_guard.as_mut() {
                guard.phase = FlowGuardPhase::Error;
                guard.error = Some(error.unwrap_or_else(|| {
                    "The flow could not be saved; fix the error in the editor and try again."
                        .to_owned()
                }));
            }
            cx.notify();
            return;
        }
        let Some(guard) = self.flow_guard.take() else {
            return;
        };
        self.perform_flow_guard_action(guard.action, window, cx);
    }

    /// Run the navigation a Save/Discard on the guard allowed.
    fn perform_flow_guard_action(
        &mut self,
        action: FlowGuardAction,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match action {
            FlowGuardAction::GoBack => self.go_back_now(window, cx),
            FlowGuardAction::FlowEditorBack => self.flow_editor_back_now(window, cx),
            FlowGuardAction::OpenSection(section) => self.open_section_now(section, window, cx),
            FlowGuardAction::SelectRepo(repo) => self.select_repo_now(repo, window, cx),
            FlowGuardAction::OpenFlowEditor { repo, flow, path } => {
                self.open_flow_in_editor_now(repo, flow, path, window, cx);
            }
            FlowGuardAction::OpenRunTemplate(repo) => {
                self.open_run_template_now(repo, window, cx);
            }
            FlowGuardAction::OpenRun(key) => self.open_run_now(key, window, cx),
            FlowGuardAction::NewRun(repo) => self.open_new_run(repo, window, cx),
            FlowGuardAction::AddRepo => self.open_add_repo_now(window, cx),
            FlowGuardAction::CloseWindow => {
                window.remove_window();
            }
        }
        cx.notify();
    }

    /// The New run navigation through the flow editor's unsaved-changes guard.
    /// The guard's own continuation calls raw `open_new_run` once resolved.
    pub(crate) fn open_new_run_guarded(
        &mut self,
        repo: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.flow_guard_blocks(FlowGuardAction::NewRun(repo.clone()), window, cx) {
            return;
        }
        self.open_new_run(repo, window, cx);
    }

    /// Save from the guard dialog; the pending action resumes when it lands.
    fn flow_guard_save(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        let Some(guard) = self.flow_guard.as_ref() else {
            return;
        };
        if guard.phase == FlowGuardPhase::Saving {
            return;
        }
        let workflow = self.screens.workflow_for_probe();
        if !workflow.read(cx).can_save() {
            if let Some(guard) = self.flow_guard.as_mut() {
                guard.phase = FlowGuardPhase::Error;
                guard.error = Some("There is nothing this editor can save right now.".to_owned());
            }
            cx.notify();
            return;
        }
        workflow.update(cx, |screen, cx| screen.save_from_shortcut(cx));
        if let Some(guard) = self.flow_guard.as_mut() {
            guard.phase = FlowGuardPhase::Saving;
            guard.error = None;
        }
        cx.notify();
    }

    /// Discard the editor's unsaved edits and continue the pending navigation.
    fn flow_guard_discard(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(guard) = self.flow_guard.take() else {
            return;
        };
        let workflow = self.screens.workflow_for_probe();
        workflow.update(cx, |screen, cx| {
            screen.discard_changes(cx);
        });
        self.perform_flow_guard_action(guard.action, window, cx);
    }

    /// Cancel the guard and return focus to the editor.
    fn cancel_flow_guard(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.flow_guard.take().is_none() {
            return;
        }
        if let Some(focus) = self.flow_guard_return_focus.take() {
            window.focus(&focus, cx);
        } else {
            window.focus(&self.board_focus, cx);
        }
        cx.notify();
    }

    /// Save the visible flow editor from `Ctrl+S`. Returns whether a save was
    /// started.
    fn save_flow_editor(&mut self, cx: &mut Context<Self>) -> bool {
        if self.flow_guard.is_some() {
            return false;
        }
        if self.section != Section::Repos || self.screen != Some(Screen::Workflow) {
            return false;
        }
        let workflow = self.screens.workflow_for_probe();
        if !workflow.read(cx).can_save() {
            return false;
        }
        workflow.update(cx, |screen, cx| screen.save_from_shortcut(cx));
        cx.notify();
        true
    }

    /// Refresh the flow editor's active-run labels from the scan, so a save's
    /// clean-tree warning names the live runs it will block.
    fn refresh_workflow_live_runs(&self, repo: &Path, cx: &mut gpui::App) {
        let runs: Vec<String> = self
            .snapshot
            .repo(repo)
            .map(|view| {
                view.active_runs()
                    .filter(|run| {
                        matches!(
                            run.column,
                            crate::store::Column::Triage
                                | crate::store::Column::Ready
                                | crate::store::Column::Waiting
                                | crate::store::Column::Blocked
                                | crate::store::Column::Paused
                        )
                    })
                    .map(|run| format!("{} ({})", run.title, run.column.label()))
                    .collect()
            })
            .unwrap_or_default();
        let workflow = self.screens.workflow_for_probe();
        workflow.update(cx, |screen, cx| screen.set_live_runs(runs, cx));
    }

    /// Keep the filter, cursor and open run attached to things the new
    /// snapshot still holds.
    fn reconcile_selection(&mut self) {
        if let Some(path) = &self.selected_repo
            && self.snapshot.repo(path).is_none()
        {
            self.selected_repo = None;
        }
        if self
            .scope_cursor
            .as_ref()
            .is_some_and(|path| self.snapshot.repo(path).is_none())
        {
            self.scope_cursor = self.selected_repo.clone();
        }
        // An armed row whose repository left the scan has nothing left to
        // confirm: clear it rather than arm a confirm for something the list no
        // longer holds.
        if self
            .forget_armed
            .as_deref()
            .is_some_and(|armed| self.snapshot.repo(armed).is_none())
        {
            self.forget_armed = None;
        }
        let visible = self.visible_keys();
        if self
            .cursor
            .as_ref()
            .is_none_or(|cursor| !visible.contains(cursor))
        {
            self.cursor = visible.first().cloned();
        }
        if let Some(selected) = &self.selected_run
            && self.snapshot.find(selected).is_none()
        {
            // The scan lost the run; that is not a navigation step, so the
            // history stack stays where the person left it.
            self.selected_run = None;
            self.run_ui.reset();
            if self.section == Section::Runs {
                self.screen = None;
            }
        }
        // Only a Runs-section screen is a run screen. A Repos flow view, Flow
        // detail or flow-scoped editor must survive a scan even though no run
        // is open (or the open run left the snapshot).
        if self.section == Section::Runs
            && self.screen.is_some()
            && self
                .selected_run
                .as_ref()
                .is_none_or(|key| self.snapshot.find(key).is_none())
        {
            // The open run left the snapshot: fall back to the board.
            self.screen = None;
            self.run_ui.reset();
        }
        if self.active_runs().next().is_none() {
            // No active runs exist: the title-bar group and its popover are
            // hidden.
            self.status.open = false;
        }
        self.persist_last_view();
    }

    /// The keys of every card the board shows, in its row-major order: the
    /// snapshot's repository rows, then the workflow-ordered lanes inside each
    /// row. The cursor never stands on a card the scope, filter or query hides.
    pub(crate) fn visible_keys(&self) -> Vec<RunKey> {
        crate::ui::board_model::board_lens(
            &self.snapshot,
            self.selected_repo.as_deref(),
            self.filter,
            self.attention_first,
            &self.query,
            &self.settings.archived,
        )
        .rows
        .into_iter()
        .flat_map(|row| row.cells.into_iter().flatten())
        .map(|card| card.run.key.clone())
        .collect()
    }

    /// Open a repository's flow view from a context menu: from the Repos list
    /// it is the ordinary row selection; from the Runs list it leaves the
    /// board for the Repos section and pushes the board view first.
    pub(crate) fn open_repo_flows(
        &mut self,
        path: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.section == Section::Repos {
            self.select_repo(Some(path), window, cx);
        } else {
            self.open_repo_from_board(path, window, cx);
        }
    }

    pub(crate) fn select_repo(
        &mut self,
        repo: Option<PathBuf>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.flow_guard_blocks(FlowGuardAction::SelectRepo(repo.clone()), window, cx) {
            return;
        }
        self.select_repo_now(repo, window, cx);
    }

    /// Select a repository without the flow-editor guard.
    fn select_repo_now(
        &mut self,
        repo: Option<PathBuf>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let scope_list_focused = self.runs_list_focus.is_focused(window);
        // Selecting a row behind the Add page leaves the page (discarding its
        // form) and lands on the selected repository's flow view. Opening the
        // page already pushed the view it replaced, so no second entry is
        // pushed here.
        let closed_add = self.add_repo.take().is_some();
        if self
            .pending_added_repo
            .as_deref()
            .is_some_and(|pending| repo.as_deref() != Some(pending))
        {
            self.pending_added_repo = None;
        }
        // In the Repositories list, **All Repos** opens the Runs board on the
        // same all-repositories scope as the board's own All Repos row: the
        // repository flow view's **Back to repositories** lands there too.
        // The Runs list's All Repos selection keeps its existing behavior.
        // Behind the Add page this leaves the page; opening the page already
        // pushed the view it replaced, so no second entry is pushed here.
        if self.section == Section::Repos && repo.is_none() {
            self.show_runs_board_all_repos(!closed_add, window, cx);
            return;
        }
        // Selecting a repository shows its flow view. A click on the selected
        // row while Flow detail or the editor is open is still that move, not
        // a no-op; while the flow view already shows, reselecting only focuses.
        let leaving_flow_screen =
            self.section == Section::Repos && self.screen != Some(Screen::RepoFlows);
        if self.selected_repo == repo && !leaving_flow_screen && !closed_add {
            if !scope_list_focused {
                self.focus_detail_target(window, cx);
            }
            return;
        }
        if leaving_flow_screen && !closed_add {
            self.push_history();
        }
        // In the Runs section a scope change is one history step, from the
        // Runs list or any other scope entry: the view being left is pushed
        // once here and [`FlowApp::adopt_repo`] never pushes a second entry.
        // Reselecting the same scope returned above, and a selection behind
        // the Add page already has the view it replaced on the stack.
        let runs_scope_step =
            self.section == Section::Runs && self.selected_repo != repo && !closed_add;
        if runs_scope_step {
            self.push_history();
        }
        self.repo_cursor = repo.clone();
        self.adopt_repo(repo, cx);
        if self.section == Section::Repos {
            if self.screen != Some(Screen::RepoFlows) {
                self.flow_route = None;
                self.open_screen(Some(Screen::RepoFlows), window, cx);
            } else {
                self.refresh_screens(Some(&mut *window), cx);
            }
        }
        // Keep keyboard focus on the scope list when it made the choice; never
        // park focus on `board_focus` while a run pane is drawn over the board.
        if !scope_list_focused {
            self.focus_detail_target(window, cx);
        }
    }

    /// The repository the window has selected, without a frame of its own,
    /// keeping the cursor and the open run attached to what the scope still
    /// holds.
    ///
    /// The repository list, the detail's head and the runs list's scope all
    /// read this one value. A repository added from the list's `+` is selected
    /// through this too, so the editor moves with the head it sits under.
    /// This is the scope value itself, not a navigation step: callers that
    /// move the scope push the view being left exactly once (the Runs list's
    /// scope row through [`FlowApp::select_repo`], the board's repository name
    /// through [`FlowApp::open_repo_from_board`]), so a scope change can never
    /// land on the stack twice.
    pub(crate) fn adopt_repo(&mut self, repo: Option<PathBuf>, cx: &mut Context<Self>) {
        self.selected_repo = repo;
        self.scope_cursor = self.selected_repo.clone();
        let visible = self.visible_keys();
        self.cursor = visible.first().cloned();
        // In the Repos section the head and the screen under it read two values:
        // the window's selection and the screen's own. Point the screen now,
        // while `screen` still names the open one, so a row clicked here moves
        // the editor with the head it sits under.
        if self.section == Section::Repos {
            self.refresh_screens(None, cx);
        }
        // A scope that no longer holds the open run closes it — but that is
        // the Runs section's detail; the Repos section's screen is not a run,
        // and closing it here would leave the section with no screen to point.
        if self.section == Section::Runs
            && let Some(selected) = &self.selected_run
            && !self
                .snapshot
                .runs_for(self.selected_repo.as_deref())
                .any(|run| &run.key == selected)
        {
            // The scope change was the navigation push above, so closing the
            // out-of-scope run here must not push a second entry.
            self.clear_detail();
        }
        self.persist_last_view();
        cx.notify();
    }

    /// Open the Add repository page in the detail pane, pushing the view the
    /// page replaces so Back/Cancel/Escape restore it. The list stays beside
    /// the page and the page works with zero repositories.
    pub(crate) fn open_add_repo(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.flow_guard_blocks(FlowGuardAction::AddRepo, window, cx) {
            return;
        }
        self.open_add_repo_now(window, cx);
    }

    /// Open the Add repository page without the flow-editor guard.
    fn open_add_repo_now(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(page) = self.add_repo.clone() {
            page.update(cx, |page, cx| page.focus_path(window, cx));
            return;
        }
        self.new_run = None;
        self.push_history();
        // The page belongs to Repos; opening it from the zero-repo Runs list
        // lands the section there, while a Repos screen (Flow detail/editor)
        // stays behind the page for Cancel to restore.
        if self.section != Section::Repos {
            self.section = Section::Repos;
            self.screen = Some(Screen::RepoFlows);
            self.flow_route = None;
        }
        let configured = self.settings.repos.clone();
        let page = cx.new(|cx| ReposAddPage::new(configured, window, cx));
        cx.subscribe(&page, |this, _page, event: &ReposAddEvent, cx| {
            this.on_repos_add_event(event, cx);
        })
        .detach();
        self.add_repo = Some(page);
        cx.notify();
    }

    /// The Add page emitted Submit or Cancel: remember the move until the next
    /// frame, where the window can persist settings, scan, navigate and focus.
    fn on_repos_add_event(&mut self, event: &ReposAddEvent, cx: &mut Context<Self>) {
        match event {
            ReposAddEvent::Submit { path } => {
                self.pending_nav = Some(PendingNav::AddRepoSubmit { path: path.clone() });
            }
            ReposAddEvent::Cancel => {
                self.pending_nav = Some(PendingNav::AddRepoCancel);
            }
            ReposAddEvent::BackToRepositories => {
                self.pending_nav = Some(PendingNav::AddRepoBackToRepositories);
            }
        }
        cx.notify();
    }

    /// Leave the Add page and restore the view it was opened over through
    /// history, discarding its unsaved form. Cancel and Escape take this path;
    /// the title-bar Back reaches the same prior view via
    /// [`FlowApp::apply_view`]. The header's **Back to repositories** instead
    /// lands on the Runs board with All Repos scope.
    pub(crate) fn close_add_repo(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.add_repo.take().is_none() {
            return;
        }
        if self.history.is_empty() {
            window.focus(&self.board_focus, cx);
        } else {
            self.go_back(window, cx);
        }
        cx.notify();
    }

    /// The Add page's **Back to repositories**: discard the form and land on
    /// the Runs board with All Repos scope. Opening the page already pushed the
    /// view it replaced, so this move adds no history entry (title-bar Back
    /// still returns to that prior view).
    pub(crate) fn back_to_repositories_from_add(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.add_repo.take().is_none() {
            return;
        }
        self.pending_added_repo = None;
        self.show_runs_board_all_repos(false, window, cx);
        cx.notify();
    }

    /// Persist the Add page's accepted path, scan, select it and land on its
    /// repository flow view.
    fn submit_add_repo(&mut self, path: PathBuf, window: &mut Window, cx: &mut Context<Self>) {
        if self.add_repo.is_none() {
            return;
        }
        // The page validated the folder and duplicate rules before emitting;
        // re-check existence against the current filesystem and dedupe against
        // the current settings so a race cannot write a duplicate entry.
        if !path.is_dir() {
            return;
        }
        let path = if let Some(existing) = self
            .settings
            .repos
            .iter()
            .find(|known| store::same_path(known, &path))
            .cloned()
        {
            existing
        } else {
            self.settings.repos.push(path.clone());
            let added = path.clone();
            store::Settings::update(|saved| {
                if !saved.repos.contains(&added) {
                    saved.repos.push(added);
                }
            });
            path
        };
        self.add_repo = None;
        // The fresh scan builds the new repository's flow view from a snapshot
        // that already holds it, so a no-flow repository still auto-opens the
        // composer. The previous repository's view is reset and dropped for
        // that to be a first open rather than a refresh of a missing snapshot.
        self.pending_added_repo = Some(path.clone());
        self.screens.drop_repo_flows(cx);
        self.section = Section::Repos;
        self.screen = Some(Screen::RepoFlows);
        self.flow_route = None;
        self.start_scan(cx);
        self.adopt_repo(Some(path), cx);
        self.sync_search_placeholder(window, cx);
        self.focus_screen(window, cx);
        cx.notify();
    }

    /// Drop the temporary flow view once the scan carrying a just-added
    /// repository arrives, so the next frame opens that repository fresh.
    fn settle_pending_added_repo(&mut self, cx: &mut Context<Self>) {
        let Some(path) = self.pending_added_repo.clone() else {
            return;
        };
        if self.snapshot.repo(&path).is_none() {
            return;
        }
        self.pending_added_repo = None;
        if self.selected_repo.as_deref() == Some(path.as_path())
            && self.screen == Some(Screen::RepoFlows)
        {
            self.screens.drop_repo_flows(cx);
        }
    }

    /// Forget one repository from this window. The checkout is never touched.
    pub(crate) fn remove_repository(&mut self, path: &Path, cx: &mut Context<Self>) {
        self.forget_armed = None;
        let Some(index) = self
            .settings
            .repos
            .iter()
            .position(|repo| store::same_path(repo, path))
        else {
            return;
        };
        let removed = self.settings.repos.remove(index);
        self.settings.forget(&removed);
        let forgotten = removed.clone();
        store::Settings::update(|saved| saved.forget(&forgotten));
        if self
            .pending_added_repo
            .as_deref()
            .is_some_and(|pending| store::same_path(pending, &removed))
        {
            self.pending_added_repo = None;
        }
        if let Some(page) = self.add_repo.clone() {
            let configured = self.settings.repos.clone();
            page.update(cx, |page, cx| page.set_configured_repos(configured, cx));
        }
        self.start_scan(cx);
        if self
            .selected_repo
            .as_ref()
            .is_some_and(|selected| store::same_path(selected, &removed))
        {
            let next = self.settings.repos.first().cloned();
            self.adopt_repo(next, cx);
        }
        cx.notify();
    }

    /// Whether `path`'s row is armed for its second press.
    ///
    /// The armed path always comes from the snapshot's own row, so this is a
    /// plain comparison: it is read in the frame, and a frame must not touch
    /// the filesystem.
    pub(crate) fn is_forget_armed(&self, path: &Path) -> bool {
        self.forget_armed.as_deref() == Some(path)
    }

    /// The first press on a row's Forget affordance: arm it. Nothing is removed
    /// until the second press, so the arming press is harmless.
    pub(crate) fn arm_forget(&mut self, path: &Path, cx: &mut Context<Self>) {
        if self.is_forget_armed(path) {
            return;
        }
        self.forget_armed = Some(path.to_path_buf());
        cx.notify();
    }

    /// The second press on an armed row's Forget affordance: forget the
    /// repository through the one remove path, so the settings are saved and
    /// the scan restarts exactly as they do for a probe.
    pub(crate) fn forget_repository(&mut self, path: &Path, cx: &mut Context<Self>) {
        self.forget_armed = None;
        self.remove_repository(path, cx);
    }

    /// A press anywhere but the armed row's Forget affordance leaves the row
    /// alone. The window's root calls this for every press that reaches it; the
    /// affordance stops its own press, so it is the one exception.
    pub(crate) fn disarm_forget(&mut self, cx: &mut Context<Self>) {
        if self.forget_armed.take().is_some() {
            cx.notify();
        }
    }

    pub(crate) fn open_run(&mut self, key: RunKey, window: &mut Window, cx: &mut Context<Self>) {
        if self.flow_guard_blocks(FlowGuardAction::OpenRun(key.clone()), window, cx) {
            return;
        }
        self.open_run_now(key, window, cx);
    }

    /// Open a run without the flow-editor guard.
    fn open_run_now(&mut self, key: RunKey, window: &mut Window, cx: &mut Context<Self>) {
        // Switching to another run drops the triage draft of the open one: ask
        // first when it is dirty. Opening the same run is never a draft loss.
        if self.selected_run.as_ref() != Some(&key)
            && self.triage_guard_dirty_for(TriagePendingAction::SwitchRun(key.clone()), cx)
        {
            return;
        }
        self.status.open = false;
        if self.new_run.is_some() {
            self.new_run = None;
        }
        self.add_repo = None;
        // Opening a run pushes the view being left, unless it is already the
        // same run on its Run tab: reopening the same view is not navigation.
        let same = self.section == Section::Runs
            && self.selected_run.as_ref() == Some(&key)
            && self.screen == Some(Screen::Run);
        if !same {
            self.push_history();
        }
        self.cursor = Some(key.clone());
        self.selected_run = Some(key.clone());
        // the run's own tab: opening a run shows what it is doing
        self.screen = Some(Screen::Run);
        self.section = Section::Runs;
        self.flow_route = None;
        self.sync_selected_tab();
        self.sync_search_placeholder(window, cx);
        self.run_ui.reset();
        self.answer_field
            .update(cx, |state, cx| state.set_value("", window, cx));
        self.answer_area
            .update(cx, |state, cx| state.set_value("", window, cx));
        window.focus(&self.run_focus, cx);
        self.persist_last_view();
        cx.notify();
    }

    /// Close the open run as a navigation act: push the run view being left,
    /// then clear it. A scan that loses the run calls [`FlowApp::clear_detail`]
    /// directly so a scan change never invents a history entry.
    pub(crate) fn close_detail(&mut self, cx: &mut Context<Self>) {
        if self.triage_guard_dirty_for(TriagePendingAction::CloseDetail, cx) {
            return;
        }
        if self.selected_run.is_some() || self.run_tab().is_some() {
            self.push_history();
            self.clear_detail();
        }
        self.persist_last_view();
        cx.notify();
    }

    /// Clear the open run without touching the history stack.
    fn clear_detail(&mut self) {
        self.selected_run = None;
        self.screen = None;
        self.run_ui.reset();
    }

    /// Land on the Runs board with All Repos scope, pushing the view being
    /// left once so the title-bar Back restores it. This is the one door for
    /// the repository flow view's **Back to repositories** and the Repositories
    /// list's **All Repos** row; the Runs list's All Repos selection keeps its
    /// existing path.
    pub(crate) fn open_runs_board_all_repos(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.show_runs_board_all_repos(true, window, cx);
    }

    /// The shared move behind [`FlowApp::open_runs_board_all_repos`]. A
    /// selection made behind the Add repository page passes `push_history =
    /// false`: opening that page already pushed the view it replaced.
    fn show_runs_board_all_repos(
        &mut self,
        push_history: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let on_board = self.section == Section::Runs
            && self.selected_run.is_none()
            && self.selected_repo.is_none()
            && self.screen.is_none()
            && self.new_run.is_none()
            && self.add_repo.is_none();
        if on_board {
            window.focus(&self.board_focus, cx);
            return;
        }
        self.new_run = None;
        self.add_repo = None;
        self.pending_added_repo = None;
        if push_history {
            self.push_history();
        }
        if self.selected_run.take().is_some() {
            self.run_ui.reset();
        }
        self.section = Section::Runs;
        self.screen = None;
        self.flow_route = None;
        self.selected_repo = None;
        self.scope_cursor = None;
        self.cursor = self.visible_keys().first().cloned();
        self.open_screen(None, window, cx);
    }

    fn sync_window_title(&mut self, window: &mut Window) {
        // One activity phrase for both the OS title and the chip: a driven run
        // is the more telling work, and the scan is the fallback.
        let mut activity = self
            .host_snapshot
            .driving_label()
            .or_else(|| self.scanning.then(|| "Scanning repositories".to_owned()));
        // With nothing driving, the one thing the title should say is that a
        // run is waiting on the person, who may be in another window. It is the
        // same number the bar's worded entry and the rail pip show: one
        // reading, of the active repositories.
        let waiting = self.active_attention_count();
        if activity.is_none() && waiting > 0 {
            activity = Some(crate::ui::status_group::attention_phrase(waiting));
        }
        let title = warpui_kit_core::activity::activity_title("Warp Flow", activity.as_deref());
        if self.window_title != title {
            window.set_window_title(&title);
            self.window_title = title;
        }
    }

    // ---- rendering ---------------------------------------------------------

    fn render_empty(&mut self, cx: &mut Context<Self>) -> AnyElement {
        div()
            .flex_1()
            .min_h_0()
            .flex()
            .items_center()
            .justify_center()
            .child(
                div()
                    .id("flow-empty")
                    .debug_selector(|| "flow-empty".into())
                    .w(px(460.))
                    .flex()
                    .flex_col()
                    .gap(px(8.))
                    .rounded(px(8.))
                    .border_1()
                    .border_color(theme::hairline())
                    .bg(theme::panel())
                    .p(px(24.))
                    .child(
                        div()
                            .text_size(px(theme::font_list_title()))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(theme::text())
                            .child("No repository configured"),
                    )
                    .child(
                        div()
                            .text_size(px(theme::font_body()))
                            .text_color(theme::text_dim())
                            .child("Start warp-flow with a repository and it is remembered here."),
                    )
                    .child(div().debug_selector(|| "flow-empty-add".into()).child(
                        controls::button(
                            "flow-empty-add-button",
                            "Add repository",
                            controls::BtnKind::Primary(theme::on_accent()),
                            theme::accent(),
                            theme::font_control(),
                            true,
                            cx.listener(|this, _, window, cx| this.open_add_repo(window, cx)),
                        ),
                    ))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(6.))
                            .text_size(px(theme::font_sub()))
                            .text_color(theme::text_muted())
                            .child(
                                div()
                                    .debug_selector(|| "flow-empty-hint".into())
                                    .px(px(6.))
                                    .py(px(3.))
                                    .rounded(px(6.))
                                    .bg(theme::well())
                                    .border_1()
                                    .border_color(theme::hairline())
                                    .font_family(theme::code_font())
                                    .text_color(theme::text_dim())
                                    .child("--repo <path>"),
                            )
                            .child("adds one repository at a time; repeat the flag for more."),
                    ),
            )
            .into_any_element()
    }

    // ---- keyboard ----------------------------------------------------------

    // ---- probe accessors ---------------------------------------------------

    /// The board's focus handle, for the keyboard probe.
    #[doc(hidden)]
    pub fn board_focus_handle(&self) -> FocusHandle {
        self.board_focus.clone()
    }

    /// One rail item's focus handle, for the keyboard probe.
    #[doc(hidden)]
    pub fn rail_focus_handle(&self, section: Section) -> FocusHandle {
        match section {
            Section::Runs => self.runs_rail_focus.clone(),
            Section::Repos => self.repos_rail_focus.clone(),
            Section::Settings => self.settings_rail_focus.clone(),
        }
    }

    /// The title-bar Back focus handle, for the keyboard probe.
    #[doc(hidden)]
    pub fn back_focus_handle(&self) -> FocusHandle {
        self.back_focus.clone()
    }

    /// The list toggle's focus handle, for the keyboard probe.
    #[doc(hidden)]
    pub fn list_toggle_focus_handle(&self) -> FocusHandle {
        self.list_toggle_focus.clone()
    }

    /// The status trigger's focus handle, for the popover keyboard probe.
    #[doc(hidden)]
    pub fn status_focus_handle(&self) -> FocusHandle {
        self.status_focus.clone()
    }

    /// The status popover list's roving focus handle, for the keyboard probe.
    #[doc(hidden)]
    pub fn status_list_focus_handle(&self) -> FocusHandle {
        self.status_list_focus.clone()
    }

    /// The board filter trigger's focus handle, for the menu keyboard probe.
    #[doc(hidden)]
    pub fn filter_focus_handle(&self) -> FocusHandle {
        self.filter_focus.clone()
    }

    /// The filter menu's All runs row focus handle, for the menu keyboard
    /// probe.
    #[doc(hidden)]
    pub fn filter_all_focus_handle(&self) -> FocusHandle {
        self.filter_all_focus.clone()
    }

    /// The Attention-First empty state's Show all runs focus handle.
    #[doc(hidden)]
    pub fn empty_all_runs_focus_handle(&self) -> FocusHandle {
        self.empty_all_runs_focus.clone()
    }

    /// One Settings group row's focus handle, for the keyboard probe.
    #[doc(hidden)]
    pub fn settings_group_focus_handle(&self, group: SettingsGroup) -> FocusHandle {
        let index = SettingsGroup::ALL
            .iter()
            .position(|candidate| *candidate == group)
            .unwrap_or(0);
        self.settings_group_focuses[index].clone()
    }

    /// The Runs scope list's focus handle, for the list keyboard probe.
    #[doc(hidden)]
    pub fn runs_list_focus_handle(&self) -> FocusHandle {
        self.runs_list_focus.clone()
    }

    /// The number the rail pip draws, for the status probe: the same reading
    /// the bar's worded entry and the OS title take.
    #[doc(hidden)]
    pub fn rail_pip_number_for_probe(&self) -> usize {
        self.rail_pip_number()
    }

    /// Archive or restore a repository the way the Repos row's menu does, for
    /// the status probe's active-scope fixture.
    #[doc(hidden)]
    pub fn set_archived_for_probe(
        &mut self,
        path: PathBuf,
        archived: bool,
        cx: &mut Context<Self>,
    ) {
        if self.settings.is_archived(&path) != archived {
            self.toggle_archived(path, cx);
        }
        cx.notify();
    }

    /// The snapshot the current frame renders.
    #[doc(hidden)]
    pub fn snapshot_for_probe(&self) -> &Snapshot {
        &self.snapshot
    }

    /// The board's keyboard cursor.
    #[doc(hidden)]
    pub fn cursor_for_probe(&self) -> Option<&RunKey> {
        self.cursor.as_ref()
    }

    /// The board scroller's offset and viewport, for the reveal probe.
    #[doc(hidden)]
    pub fn board_scroll_for_probe(&self) -> (gpui::Point<gpui::Pixels>, Bounds<gpui::Pixels>) {
        (self.board_scroll.offset(), self.board_scroll.bounds())
    }

    /// The scroller's maximum offset, for the reveal probe.
    #[doc(hidden)]
    pub fn action_error_for_probe(&self) -> Option<&str> {
        self.run_ui.action_error.as_deref()
    }

    pub fn board_max_offset_for_probe(&self) -> gpui::Point<gpui::Pixels> {
        self.board_scroll.max_offset()
    }

    /// Where the last frame painted `key`'s card, in window coordinates.
    #[doc(hidden)]
    pub fn card_bounds_for_probe(&self, key: &RunKey) -> Option<Bounds<gpui::Pixels>> {
        self.card_bounds
            .borrow()
            .iter()
            .find(|(card, _)| card == key)
            .map(|(_, bounds)| *bounds)
    }

    /// Open `key`'s detail pane, as a click or Enter would.
    #[doc(hidden)]
    pub fn open_run_for_probe(&mut self, key: RunKey, window: &mut Window, cx: &mut Context<Self>) {
        self.open_run(key, window, cx);
    }

    /// Move the cursor as a key press would, for the reveal probe.
    #[doc(hidden)]
    pub fn press_for_probe(
        &mut self,
        key: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let key = match key {
            "up" => ListKey::Up,
            "down" => ListKey::Down,
            "left" => ListKey::Left,
            "right" => ListKey::Right,
            "home" => ListKey::Home,
            "end" => ListKey::End,
            _ => return false,
        };
        self.move_cursor(key, window, cx)
    }

    /// The selected repository filter (`None` is "All repos").
    #[doc(hidden)]
    pub fn selected_repo_for_probe(&self) -> Option<&Path> {
        self.selected_repo.as_deref()
    }

    /// Put the window's selected scope on `repo` without a navigation step, so
    /// a probe can stand on a scope the scan does not hold (a stale selection
    /// left after the repository left the scan). Pushes no history entry.
    #[doc(hidden)]
    pub fn set_scope_for_probe(&mut self, repo: Option<PathBuf>, cx: &mut Context<Self>) {
        self.adopt_repo(repo, cx);
    }

    /// The run screen's run, or `None` while the board is shown.
    #[doc(hidden)]
    pub fn run_screen_for_probe(&self) -> Option<&RunKey> {
        (self.screen == Some(Screen::Run))
            .then_some(self.selected_run.as_ref())
            .flatten()
    }

    /// The screen the window shows, for the routing probe.
    #[doc(hidden)]
    pub fn screen_for_probe(&self) -> Option<Screen> {
        self.screen
    }

    /// The repository flow route Flow detail or the flow-scoped editor is
    /// showing, for the routing probe: configured repository, engine slot and
    /// flow file.
    #[doc(hidden)]
    pub fn flow_route_for_probe(&self) -> Option<(PathBuf, Option<FlowRef>, PathBuf)> {
        self.flow_route
            .as_ref()
            .map(|route| (route.repo.clone(), route.flow.clone(), route.path.clone()))
    }

    /// The Add repository page entity while the route is open, for a probe
    /// that reads its path, error and candidate facts.
    #[doc(hidden)]
    pub fn add_repo_page_for_probe(&self) -> Option<Entity<ReposAddPage>> {
        self.add_repo.clone()
    }

    /// The run the detail pane (and Back) keeps selected.
    #[doc(hidden)]
    pub fn selected_run_for_probe(&self) -> Option<&RunKey> {
        self.selected_run.as_ref()
    }

    /// The rail section the window shows, for the history probe.
    #[doc(hidden)]
    pub fn section_for_probe(&self) -> Section {
        self.section
    }

    /// The run column's current filter, for the history probe.
    #[doc(hidden)]
    pub fn filter_for_probe(&self) -> RunFilter {
        self.filter
    }

    /// Change the filter the way the menu does: a view-state change that
    /// never pushes history.
    #[doc(hidden)]
    pub fn set_filter_for_probe(&mut self, filter: RunFilter, cx: &mut Context<Self>) {
        self.set_filter(filter, cx);
    }

    /// Whether the board is on the default Attention First lens, for the
    /// board probes.
    #[doc(hidden)]
    pub fn attention_first_for_probe(&self) -> bool {
        self.attention_first
    }

    /// Select or leave the Attention First lens the way the menu does, for the
    /// board probes.
    #[doc(hidden)]
    pub fn set_attention_first_for_probe(&mut self, on: bool, cx: &mut Context<Self>) {
        self.set_attention_first(on, cx);
    }

    /// The lane index's roving focus handle, for the keyboard probe.
    #[doc(hidden)]
    pub fn lane_index_focus_handle(&self) -> FocusHandle {
        self.lane_index_focus.clone()
    }

    /// The title-bar query, for the history probe before the search field
    /// exists (Task 14 owns the field). The value is memory-only.
    #[doc(hidden)]
    pub fn query_for_probe(&self) -> &str {
        &self.query
    }

    /// Set the query the way the search field will: a view-state change that
    /// never pushes history.
    #[doc(hidden)]
    pub fn set_query_for_probe(&mut self, query: impl Into<String>, cx: &mut Context<Self>) {
        self.set_query(query, cx);
    }

    /// The title-bar search field, for the search probe to read its text,
    /// selection and focus handle.
    #[doc(hidden)]
    pub fn search_field_for_probe(&self) -> Entity<InputState> {
        self.search_field.clone()
    }

    /// The title-bar search input's focus handle, for the Ctrl+K probe.
    #[doc(hidden)]
    pub fn search_focus_handle_for_probe(&self) -> FocusHandle {
        self.search_focus.clone()
    }

    /// How many views the Back stack holds.
    #[doc(hidden)]
    pub fn history_len_for_probe(&self) -> usize {
        self.history.len()
    }

    /// Whether the Open brief dialog is up, for the question/brief probe.
    #[doc(hidden)]
    pub fn brief_open_for_probe(&self) -> bool {
        self.run_ui.brief.is_some()
    }

    /// Whether the shared review-confirmation dialog is up, for probes.
    #[doc(hidden)]
    pub fn review_modal_open_for_probe(&self) -> bool {
        self.run_ui.review_modal.is_some()
    }

    /// Whether the flow editor's unsaved-changes guard dialog is up, for
    /// navigation-guard probes.
    #[doc(hidden)]
    pub fn flow_guard_open_for_probe(&self) -> bool {
        self.flow_guard.is_some()
    }

    /// The confirmation's real rows, for probes.
    #[doc(hidden)]
    pub fn review_modal_content_for_probe(
        &self,
    ) -> Option<crate::ui::changes_model::ConfirmContent> {
        self.run_ui
            .review_modal
            .as_ref()
            .map(|modal| modal.content_for_probe())
    }

    /// Why the last confirmation could not be sent, for probes.
    #[doc(hidden)]
    pub fn review_modal_error_for_probe(&self) -> Option<String> {
        self.run_ui
            .review_modal
            .as_ref()
            .and_then(|modal| modal.error_for_probe())
    }

    /// Whether a confirmation is in flight, for probes.
    #[doc(hidden)]
    pub fn review_modal_pending_for_probe(&self) -> bool {
        self.run_ui
            .review_modal
            .as_ref()
            .is_some_and(|modal| modal.pending_for_probe())
    }

    /// Whether a held-result approval is waiting for the next scan, for probes.
    #[doc(hidden)]
    pub fn held_approval_pending_for_probe(&self) -> bool {
        self.run_ui.held_approval_pending
    }

    /// Whether Back is enabled: the history stack is non-empty.
    #[doc(hidden)]
    pub fn back_enabled_for_probe(&self) -> bool {
        !self.history.is_empty()
    }

    /// The memory-only view state, for selection-restore assertions.
    #[doc(hidden)]
    pub fn view_state_for_probe(&self) -> &ViewState {
        &self.view_state
    }

    /// The memory-only view state, for a probe that seeds selections before a
    /// navigation snapshot.
    #[doc(hidden)]
    pub fn view_state_mut_for_probe(&mut self) -> &mut ViewState {
        &mut self.view_state
    }

    /// The run screen's scroller offset and viewport, for the scroll probe.
    #[doc(hidden)]
    pub fn run_scroll_for_probe(&self) -> (gpui::Point<gpui::Pixels>, Bounds<gpui::Pixels>) {
        (self.run_scroll.offset(), self.run_scroll.bounds())
    }

    /// The run screen's focus handle, for its own Escape handling.
    #[doc(hidden)]
    pub fn run_focus_handle(&self) -> FocusHandle {
        self.run_focus.clone()
    }

    /// The open question's title and radio handles, for the keyboard probes:
    /// `(title, yes, no)`.
    #[doc(hidden)]
    pub fn question_focus_for_probe(
        &self,
    ) -> (
        Option<FocusHandle>,
        Option<FocusHandle>,
        Option<FocusHandle>,
    ) {
        (
            self.run_ui.question_title.clone(),
            self.run_ui.question_yes.clone(),
            self.run_ui.question_no.clone(),
        )
    }

    /// The host snapshot the current frame renders.
    #[doc(hidden)]
    pub fn host_snapshot_for_probe(&self) -> &HostSnapshot {
        &self.host_snapshot
    }

    /// The text the window-level answer field currently holds, so a probe can
    /// prove one run's draft is not visible for another.
    #[doc(hidden)]
    pub fn answer_draft_for_probe(&self, cx: &gpui::App) -> String {
        self.answer_field.read(cx).value().to_string()
    }

    /// The text the window-level answer area currently holds, so a probe can
    /// prove one run's draft is not visible for another.
    #[doc(hidden)]
    pub fn answer_area_draft_for_probe(&self, cx: &gpui::App) -> String {
        self.answer_area.read(cx).value().to_string()
    }

    /// The host, so a probe can inspect phases and logs directly.
    #[doc(hidden)]
    pub fn host_for_probe(&self) -> &Arc<Host> {
        &self.host
    }

    /// The Needs triage band's editable spec, once the raw read has built it.
    #[doc(hidden)]
    pub fn triage_editor_for_probe(
        &self,
    ) -> Option<gpui::Entity<warpui_kit_markdown::LiveEditorState>> {
        self.run_ui.triage.editor_for_probe()
    }

    /// Whether the triage brief's unsaved draft currently holds Start back.
    #[doc(hidden)]
    pub fn triage_blocks_start_for_probe(&self, cx: &gpui::App) -> bool {
        self.triage_blocks_start(cx)
    }

    /// The screens the rail opens, for a probe that drives one directly.
    #[doc(hidden)]
    pub fn screens_for_probe(&self) -> &Screens {
        &self.screens
    }

    /// The settings the window currently scans, for a probe that checks a
    /// reload.
    #[doc(hidden)]
    pub fn settings_for_probe(&self) -> &store::Settings {
        &self.settings
    }

    /// Add `path` as a remembered repository, for a probe that drives the list
    /// without typing into the popover.
    ///
    /// The button's own checks come first: a folder that exists, and no
    /// duplicate. Saving is what the button does, so the window is told the
    /// same way.
    #[doc(hidden)]
    pub fn add_repository_for_probe(
        &mut self,
        path: PathBuf,
        cx: &mut Context<Self>,
    ) -> std::result::Result<(), String> {
        let path = path.canonicalize().unwrap_or(path);
        if !path.is_dir() {
            return Err(format!("{} is not a folder.", path.display()));
        }
        if self
            .settings
            .repos
            .iter()
            .any(|known| store::same_path(known, &path))
        {
            return Err(format!(
                "{} is already a repository of this window.",
                store::display_path(&path)
            ));
        }
        self.settings.repos.push(path.clone());
        let added = path.clone();
        store::Settings::update(|saved| {
            if !saved.repos.contains(&added) {
                saved.repos.push(added);
            }
        });
        self.pending_added_repo = Some(path.clone());
        self.screens.drop_repo_flows(cx);
        self.start_scan(cx);
        self.adopt_repo(Some(path), cx);
        Ok(())
    }

    /// Forget `path` for a probe, by the path rather than the row's index.
    #[doc(hidden)]
    pub fn remove_repository_for_probe(
        &mut self,
        path: &Path,
        cx: &mut Context<Self>,
    ) -> std::result::Result<(), String> {
        if !self
            .settings
            .repos
            .iter()
            .any(|known| store::same_path(known, path))
        {
            return Err(format!(
                "{} is not a repository of this window.",
                store::display_path(path)
            ));
        }
        self.remove_repository(path, cx);
        Ok(())
    }
}

impl FlowApp {
    /// The flow editor's Save / Discard / Cancel guard: one blocking dialog
    /// over the whole window while a navigation waits on the unsaved graph.
    fn render_flow_guard(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let Some(guard) = self.flow_guard.as_ref() else {
            return div().into_any_element();
        };
        let phase = guard.phase;
        let error = guard.error.clone();
        let saving = phase == FlowGuardPhase::Saving;
        let action_line = match guard.action {
            FlowGuardAction::CloseWindow => "Closing the window will discard the unsaved graph.",
            _ => "Leaving the editor will replace the unsaved graph.",
        };
        let save_click = cx.listener(|this, _, window, cx| {
            cx.stop_propagation();
            this.flow_guard_save(window, cx);
        });
        let discard_click = cx.listener(|this, _, window, cx| {
            cx.stop_propagation();
            this.flow_guard_discard(window, cx);
        });
        let cancel_click = cx.listener(|this, _, window, cx| {
            cx.stop_propagation();
            this.cancel_flow_guard(window, cx);
        });
        let close_x = cx.listener(|this, _, window, cx| {
            cx.stop_propagation();
            this.cancel_flow_guard(window, cx);
        });
        let escape = cx.listener(|this, event: &gpui::KeyDownEvent, window, cx| {
            if event.keystroke.key == "escape" {
                cx.stop_propagation();
                this.cancel_flow_guard(window, cx);
            }
        });
        let title = div().flex_1().min_w_0().flex().flex_col().child(
            div()
                .id("flow-flow-guard-title")
                .debug_selector(|| "flow-flow-guard-title".into())
                .role(gpui::Role::Heading)
                .aria_label("Unsaved flow changes")
                .text_size(px(theme::font_brand()))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(theme::text())
                .child("Unsaved flow changes"),
        );
        let header = shell::dialog_header_element(
            title,
            controls::quiet_close(
                "flow-flow-guard-x-button",
                "Close the unsaved-changes dialog",
            )
            .debug_selector(|| "flow-flow-guard-x".into())
            .on_click(close_x),
        );
        let mut body = div()
            .id("flow-flow-guard-body")
            .debug_selector(|| "flow-flow-guard-body".into())
            .flex()
            .flex_col()
            .gap(px(theme::scaled(10.)))
            .px(px(theme::scaled(16.)))
            .py(px(theme::scaled(14.)))
            .text_size(px(theme::font_body()))
            .line_height(relative(1.45))
            .text_color(theme::text_dim())
            .whitespace_normal()
            .child(format!(
                "The flow editor has unsaved changes. {action_line} Save them, discard them, \
                 or cancel and stay."
            ));
        if saving {
            body = body.child(
                div()
                    .id("flow-flow-guard-saving")
                    .debug_selector(|| "flow-flow-guard-saving".into())
                    .role(gpui::Role::Status)
                    .aria_label("Saving the flow…")
                    .text_size(px(theme::font_sub()))
                    .text_color(theme::text_muted())
                    .child("Saving the flow…"),
            );
        }
        if let Some(error) = &error {
            body = body.child(
                div()
                    .id("flow-flow-guard-error")
                    .debug_selector(|| "flow-flow-guard-error".into())
                    .role(gpui::Role::Status)
                    .aria_label(error.clone())
                    .text_size(px(theme::font_sub()))
                    .line_height(relative(1.45))
                    .text_color(theme::DANGER)
                    .child(error.clone()),
            );
        }
        let save_button = div()
            .debug_selector(|| "flow-flow-guard-save".into())
            .child(controls::button(
                "flow-flow-guard-save-button",
                if saving { "Saving…" } else { "Save" },
                controls::BtnKind::Primary(theme::on_accent()),
                theme::accent(),
                theme::font_control(),
                !saving,
                save_click,
            ));
        let discard_button = div()
            .debug_selector(|| "flow-flow-guard-discard".into())
            .child(controls::button(
                "flow-flow-guard-discard-button",
                "Discard",
                controls::BtnKind::Chip,
                theme::accent(),
                theme::font_control(),
                !saving,
                discard_click,
            ));
        let cancel_button = div()
            .debug_selector(|| "flow-flow-guard-cancel".into())
            .child(controls::button(
                "flow-flow-guard-cancel-button",
                "Cancel",
                controls::BtnKind::Chip,
                theme::accent(),
                theme::font_control(),
                true,
                cancel_click,
            ));
        let footer = shell::dialog_footer(
            div()
                .w_full()
                .flex()
                .items_center()
                .gap_2()
                .child(
                    div()
                        .flex_1()
                        .min_w(px(0.))
                        .text_size(px(theme::font_sub()))
                        .text_color(theme::text_muted())
                        .child(
                            "Save before leaving, discard the unsaved edits, or cancel and stay.",
                        ),
                )
                .child(cancel_button)
                .child(discard_button)
                .child(save_button),
        );
        shell::dialog_scrim()
            .id("flow-flow-guard")
            .debug_selector(|| "flow-flow-guard".into())
            .role(gpui::Role::Dialog)
            .aria_label("Unsaved flow changes")
            .on_key_down(escape)
            .on_click(cx.listener(|this, _, window, cx| {
                this.cancel_flow_guard(window, cx);
            }))
            .child(
                shell::dialog_card()
                    .id("flow-flow-guard-card")
                    .debug_selector(|| "flow-flow-guard-card".into())
                    .track_focus(&self.flow_guard_focus)
                    .occlude()
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(|_, _, cx| cx.stop_propagation())
                    .w(px(theme::scaled(580.)))
                    .max_w(relative(1.))
                    .child(header)
                    .child(body)
                    .child(footer),
            )
            .into_any_element()
    }
}

impl Render for FlowApp {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // A guard waiting on the save it started advances before any route
        // event is applied: the stored navigation runs only after the write
        // lands, or the dialog shows why it did not.
        self.advance_flow_guard(window, cx);
        // Route moves requested by the repository flow view or Flow detail
        // events are applied here, where the window is available for history
        // restore, focus and building the destination entity.
        if let Some(nav) = self.pending_nav.take() {
            match nav {
                PendingNav::OpenRun { key } => {
                    self.open_run(key, window, cx);
                }
                PendingNav::OpenFlowEditor { repo, flow, path } => {
                    self.open_flow_in_editor(repo, flow, path, window, cx);
                }
                PendingNav::CreateFirstFlow { repo } => {
                    self.open_default_menu_editor(repo, window, cx);
                }
                PendingNav::BackToRepositories => self.open_runs_board_all_repos(window, cx),
                PendingNav::AddRepoSubmit { path } => self.submit_add_repo(path, window, cx),
                PendingNav::AddRepoCancel => self.close_add_repo(window, cx),
                PendingNav::AddRepoBackToRepositories => {
                    self.back_to_repositories_from_add(window, cx)
                }
            }
        }
        self.sync_window_title(window);
        // Pane moves are rebuilt every frame from the panes actually drawn.
        self.pane_nav.begin_frame();
        // read in the frame, so the title bar's zoom glyph follows the
        // compositor without a control having to tell it
        self.maximized = warpui_kit_core::shell::is_window_maximized(window, cx);
        // read in the frame like the state above, so a window that becomes
        // floating (the user floats it) drops the control on the next paint
        self.zoom_available =
            warpui_kit_core::shell::zoom_control_in_render(window, &mut self.zoom_retry);
        // A narrow Runs auto-fold is the only place the explicit override
        // applies; leaving that state returns to the stored preference.
        if !self.auto_folds_list(window) {
            self.list_narrow_override = None;
        }
        // The list width is section-dependent until a drag saves an override:
        // keep the live width in step before either pane reads it. Auto-fold
        // changes only whether the list is drawn, never its stored width.
        self.list_width = self.effective_list_width();
        // The list is the left pane and registers before the detail below, so
        // Left from the detail reaches the list and Right returns. Both Runs
        // and Repos draw the same repository list.
        if !self.list_effectively_hidden(window)
            && matches!(self.section, Section::Runs | Section::Repos)
        {
            self.pane_nav.register(&self.runs_list_focus);
        }
        // A Changes-desk action asks for the shared confirmation through this
        // one frame seam: the window owns the history push, the focus and the
        // real window the modal needs.
        if let Some(request) = self.screens.take_pending_review_modal(cx) {
            self.open_review_modal(request, window, cx);
        }
        let detail = match self.section {
            Section::Runs => self.render_runs_detail(window, cx),
            Section::Repos => self.render_repos_detail(window, cx),
            Section::Settings => self.render_settings_detail(window, cx),
        };
        let list = if self.list_effectively_hidden(window) {
            None
        } else {
            match self.section {
                // Runs has one list, the runs; with nothing configured the
                // repositories list stands in, because its `+` is the way to
                // add the first one.
                Section::Runs if self.settings.repos.is_empty() => {
                    Some(self.render_list_pane(window, cx))
                }
                Section::Runs => Some(self.render_runs_pane(window, cx)),
                Section::Repos => Some(self.render_list_pane(window, cx)),
                // Settings' About page takes the section's whole width: its
                // own installed-family list is the pane beside its detail.
                Section::Settings if self.settings_group == SettingsGroup::About => None,
                Section::Settings => Some(self.render_settings_list(cx)),
            }
        };
        // `shell::panes()` carries `min_w_0`/`min_h_0`: a paragraph's unwrapped
        // width counts as its minimum otherwise, and a long one pushed the
        // detail's right edge off screen.
        let mut stage = shell::panes().debug_selector(|| "flow-panes".into());
        if let Some(list) = list {
            stage = stage.child(list);
        }
        // The Open brief dialog is a blocking surface over the whole window:
        // it paints above the panes it stops. The New run page is a detail
        // route (rendered by `render_runs_detail`), not a root overlay.
        let brief = self
            .run_ui
            .brief
            .is_some()
            .then(|| self.render_brief(window, cx));
        // The shared review confirmation is a blocking surface over the whole
        // window too; it is used by Changes and by the Run held-result card.
        let review_modal = self
            .run_ui
            .review_modal
            .is_some()
            .then(|| self.render_review_modal(window, cx));
        // The flow editor's unsaved-changes guard sits above every pane and
        // the editor it protects, like the shared confirmation.
        let flow_guard = self
            .flow_guard
            .is_some()
            .then(|| self.render_flow_guard(window, cx));
        // The triage dirty-draft confirmation is a root overlay too: it must
        // cover the whole window rather than scroll inside the triage band.
        let triage_confirm = self.render_triage_confirm_overlay(window, cx);
        div()
            .size_full()
            .flex()
            .flex_col()
            .bg(theme::surface())
            .text_color(theme::text())
            // The window's own key: `Ctrl+\` folds the list pane away and back,
            // wherever the focus sits in the window.
            .on_action(cx.listener(Self::toggle_list_action))
            .on_action(cx.listener(Self::show_shortcuts_action))
            // `Ctrl/Cmd+K` focuses and selects the title-bar search field.
            .on_action(cx.listener(Self::focus_search_action))
            // `Alt+←` and the title bar's Back button pop one history entry.
            .on_action(cx.listener(Self::back_action))
            .on_action(cx.listener(Self::open_runs_action))
            .on_action(cx.listener(Self::open_repos_action))
            .on_action(cx.listener(Self::open_settings_action))
            .on_action(cx.listener(Self::open_palette_action))
            .on_action(cx.listener(Self::open_action_panel_action))
            // Esc closes the status popover before any focused pane sees it.
            .capture_key_down(cx.listener(|this, event: &gpui::KeyDownEvent, window, cx| {
                if this.status.open && event.keystroke.key == "escape" {
                    this.set_status_open(false, cx);
                    window.focus(&this.status_focus, cx);
                    cx.stop_propagation();
                    return;
                }
                if this.flow_guard.is_some() && event.keystroke.key == "escape" {
                    this.cancel_flow_guard(window, cx);
                    cx.stop_propagation();
                    return;
                }
                if event.keystroke.key == "s"
                    && (event.keystroke.modifiers.control || event.keystroke.modifiers.platform)
                    && this.save_flow_editor(cx)
                {
                    cx.stop_propagation();
                }
            }))
            // Copy for read-only selections (diff/TextView text or a read-only
            // LiveEditor): neither surface takes focus, so their own Copy
            // action never dispatches. An Input context owns its own Copy and
            // keeps Ctrl/Cmd+C untouched.
            .on_key_down(
                |event: &gpui::KeyDownEvent, window: &mut Window, cx: &mut gpui::App| {
                    let modifiers = event.keystroke.modifiers;
                    if !event.keystroke.key.eq_ignore_ascii_case("c")
                        || modifiers.shift
                        || !(modifiers.control || modifiers.platform)
                        || window
                            .context_stack()
                            .iter()
                            .any(|context| context.contains("Input"))
                    {
                        return;
                    }
                    let selected = {
                        let text = gpui_kit::base::TextSelection::selected_text(window, cx);
                        (!text.is_empty())
                            .then_some(text)
                            .or_else(|| warpui_kit_markdown::read_only_selection_text(cx))
                    };
                    if let Some(text) = selected.filter(|text| !text.is_empty()) {
                        cx.write_to_clipboard(gpui::ClipboardItem::new_string(text));
                        cx.stop_propagation();
                    }
                },
            )
            // Plain Escape on an open run's tabs (notably Changes and
            // Documents, whose roots do not close the run themselves) closes
            // the run through the one history-pushing seam. Bubble phase:
            // child Esc handlers (run menu, overflow, file rail, brief,
            // modals, editors) stop propagation before this runs.
            .on_key_down(cx.listener(|this, event: &gpui::KeyDownEvent, window, cx| {
                let modifiers = event.keystroke.modifiers;
                if event.keystroke.key != "escape"
                    || modifiers.control
                    || modifiers.platform
                    || modifiers.alt
                    || modifiers.shift
                {
                    return;
                }
                if this.section != Section::Runs
                    || this.run_tab().is_none()
                    || this.screen.is_none()
                    || this.selected_run.is_none()
                    || this.new_run.is_some()
                    || this.add_repo.is_some()
                    || this.palette.open
                    || this.palette.confirm.is_some()
                    || this.shortcuts_open
                    || this.run_ui.run_menu_open
                    || this.run_ui.review_modal.is_some()
                    || this.run_ui.brief.is_some()
                    || this.run_ui.triage.confirm.is_some()
                    || this.flow_guard.is_some()
                    || this.status.open
                    || this.repo_menu.is_some()
                    || this.board_card_menu.is_some()
                    || this.repo_sort_open
                    || this.about_license_open
                    || this.triage_editor_focused(window, cx)
                    || window
                        .context_stack()
                        .iter()
                        .any(|context| context.contains("Input"))
                {
                    return;
                }
                this.close_detail(cx);
                if this.selected_run.is_none() {
                    window.focus(&this.board_focus, cx);
                }
                cx.stop_propagation();
            }))
            // A press anywhere but the armed row's Forget affordance leaves
            // that row alone; the affordance stops its own press, so it is the
            // one exception (ADR-0015: the list pane owns the lifecycle).
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| this.disarm_forget(cx)),
            )
            .on_mouse_move(cx.listener(|this, event: &gpui::MouseMoveEvent, _, cx| {
                if !this.list_resizing {
                    return;
                }
                this.drag_list_edge(f32::from(event.position.x), cx);
            }))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, _, _, cx| this.finish_list_resize(cx)),
            )
            .child(self.render_title_bar(window, cx))
            .when(self.about_license_open, |root| {
                let editor = self.about_license.clone();
                let body = match editor {
                    Some(editor) => {
                        warpui_kit_markdown::render_read_only_document_in_card(&editor, cx)
                    }
                    None => div().into_any_element(),
                };
                root.child(warpui_kit_core::about::license_dialog(
                    "flow-about-license",
                    "GNU General Public License v3.0",
                    body,
                    cx.listener(|this, _, _, cx| {
                        this.about_license_open = false;
                        cx.notify();
                    }),
                ))
            })
            .child(
                shell::stage()
                    .flex()
                    .flex_row()
                    .flex_1()
                    .min_h_0()
                    .child(self.render_rail(cx))
                    .child(stage.child(detail)),
            )
            .when(!self.notices.is_empty(), |root| {
                root.child(self.render_notices(cx))
            })
            .when(self.shortcuts_open, |root| {
                root.child(self.render_shortcuts(cx))
            })
            .children(brief)
            .children(review_modal)
            .children(flow_guard)
            .children(triage_confirm)
            .children(self.render_repo_menu(cx))
            .children(self.render_board_card_menu(cx))
            .child(gpui_kit::base::TextSelectionLayer)
            .child(self.text_menu.clone())
            .when(self.list_resizing, |root| {
                root.child(self.render_list_drag_overlay(cx))
            })
            .children(self.render_palette(window, cx))
            .children(self.render_palette_confirm(cx))
    }
}

impl FlowApp {
    /// The window's notices, newest first, in the corner the window's own
    /// overlays use. A card is the in-app channel; the desktop one is
    /// [`crate::notify::desktop`], and both are fed by the same setting.
    fn render_notices(&self, cx: &mut Context<Self>) -> AnyElement {
        let mut stack = div()
            .debug_selector(|| "flow-notices".into())
            .absolute()
            .right(px(theme::scaled(24.)))
            .bottom(px(theme::scaled(24.)))
            .flex()
            .flex_col()
            .gap(px(theme::scaled(8.)))
            .w(px(theme::scaled(340.)));
        for notice in self.notices.iter().rev() {
            stack = stack.child(self.render_notice(notice, cx));
        }
        stack.into_any_element()
    }

    fn render_notice(&self, notice: &Notice, cx: &mut Context<Self>) -> AnyElement {
        let (hue, glyph) = match notice.kind {
            NoticeKind::Waiting => (theme::CHANGES, "icons/icon-shield.svg"),
            NoticeKind::Blocked => (theme::DANGER, "icons/icon-close.svg"),
            NoticeKind::Finished => (theme::ADD, "icons/icon-check.svg"),
        };
        let click_key = notice.key.clone();
        let open_key = notice.key.clone();
        let id = notice.id;
        let label = format!(
            "{}: {} — {}. Press Enter to open the run.",
            notice.kind.label(),
            notice.title,
            notice.body
        );
        div()
            .id(SharedString::from(format!("flow-notice-{id}")))
            .debug_selector(move || format!("flow-notice-{id}"))
            .role(gpui::Role::Alert)
            .aria_label(label)
            .tab_index(0)
            .flex()
            .flex_col()
            .gap(px(3.))
            .w_full()
            .px(px(14.))
            .py(px(12.))
            .rounded(px(8.))
            .border_1()
            .border_color(hue)
            .bg(theme::surface())
            .cursor_pointer()
            .focus_visible(|style| style.bg(theme::raised()))
            .on_click(cx.listener(move |this, _, window, cx| {
                this.open_run(click_key.clone(), window, cx);
                this.dismiss_notice(id, cx);
            }))
            .on_key_down(
                cx.listener(move |this, event: &gpui::KeyDownEvent, window, cx| {
                    if matches!(event.keystroke.key.as_str(), "enter" | "space" | " ") {
                        this.open_run(open_key.clone(), window, cx);
                        this.dismiss_notice(id, cx);
                        cx.stop_propagation();
                    }
                }),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .child(icon(glyph, px(theme::icon_small()), hue))
                    .child(
                        div()
                            .text_size(px(theme::font_meta()))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(hue)
                            .child(notice.kind.label()),
                    )
                    .child(div().flex_1())
                    .child(
                        div()
                            .id(SharedString::from(format!("flow-notice-close-{id}")))
                            .debug_selector(move || format!("flow-notice-close-{id}"))
                            .cursor_pointer()
                            .a11y_button("Dismiss notification")
                            .tab_index(0)
                            .size(px(24.))
                            .rounded(px(6.))
                            .flex()
                            .items_center()
                            .justify_center()
                            .hover(|style| style.bg(theme::HOVER))
                            .focus_visible(|style| style.bg(theme::HOVER))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                cx.stop_propagation();
                                this.dismiss_notice(id, cx);
                            }))
                            .on_key_down(cx.listener(
                                move |this, event: &gpui::KeyDownEvent, window, cx| {
                                    if matches!(
                                        event.keystroke.key.as_str(),
                                        "enter" | "space" | " "
                                    ) {
                                        cx.stop_propagation();
                                        this.dismiss_notice(id, cx);
                                        window.focus(&this.board_focus, cx);
                                    }
                                },
                            ))
                            .child(icon(
                                "icons/icon-close.svg",
                                px(theme::icon_small()),
                                theme::text_muted(),
                            )),
                    ),
            )
            .child(
                div()
                    .text_size(px(theme::font_body()))
                    .font_weight(FontWeight::SEMIBOLD)
                    .line_height(relative(1.3))
                    .text_color(theme::text())
                    .child(notice.title.clone()),
            )
            .child(
                div()
                    .text_size(px(theme::font_meta()))
                    .line_height(relative(1.45))
                    .text_color(theme::text_muted())
                    .child(notice.body.clone()),
            )
            .into_any_element()
    }
}

impl FlowApp {
    /// The `Ctrl+/` action: the sheet's one entry from the keyboard.
    fn show_shortcuts_action(
        &mut self,
        _: &ShowShortcuts,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.toggle_shortcuts(window, cx);
    }

    /// The Runs section's detail: the open run, or the line that says no run is
    /// open. The runs list is the pane beside it, so the detail takes every
    /// pixel the list leaves.
    fn render_runs_detail(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let page_open = self.new_run.is_some();
        if !page_open && self.settings.repos.is_empty() {
            return self.render_empty(cx);
        }
        let open = !page_open
            && self.run_tab().is_some()
            && self
                .selected_run
                .as_ref()
                .and_then(|key| self.snapshot.find(key))
                .is_some();
        let pane = if page_open {
            self.render_new_run(window, cx)
        } else if open {
            self.render_run_pane(window, cx)
        } else {
            self.render_board(window, cx)
        };
        // The detail is the right-hand pane: its stop is the run body on the
        // Run tab, the detail wrapper on the run's other tabs, and the board
        // when no run is open. The Runs list registers first, in its own
        // render, so the order is left to right.
        if page_open {
            self.pane_nav.register(&self.detail_focus);
        } else {
            match self.screen {
                Some(Screen::Run) => self.pane_nav.register(&self.run_focus),
                Some(_) => self.pane_nav.register(&self.detail_focus),
                None => self.pane_nav.register(&self.board_focus),
            }
        }
        shell::detail_pane()
            .track_focus(&self.detail_focus)
            .on_key_down(cx.listener(|this, event: &gpui::KeyDownEvent, window, cx| {
                if let Some(direction) = warpui_kit_core::pane_nav::direction(event)
                    && this
                        .pane_nav
                        .move_from(&this.detail_focus, direction, window, cx)
                {
                    cx.stop_propagation();
                }
            }))
            .child(pane)
            .into_any_element()
    }

    /// The Repos section's detail: the Add repository page while it is open,
    /// otherwise the selected repository's flow view or Flow detail (or the
    /// flow-scoped editor handed off from them).
    fn render_repos_detail(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let body = if let Some(page) = self.add_repo.clone() {
            page.into_any_element()
        } else if self.settings.repos.is_empty() {
            self.render_empty(cx)
        } else {
            self.ensure_repo_flows_for_render(window, cx);
            self.render_repo_detail(window, cx)
        };
        // The section's keyboard target: focus_screen parks focus on
        // `board_focus`, so the window's actions (Ctrl/Cmd+K, Back, Ctrl+\)
        // still dispatch while Repos is showing. Without a rendered node for
        // the handle the keystroke has nowhere to start.
        self.pane_nav.register(&self.board_focus);
        div()
            .flex()
            .flex_col()
            .flex_1()
            .min_w_0()
            .min_h_0()
            .track_focus(&self.board_focus)
            .on_key_down(cx.listener(|this, event: &gpui::KeyDownEvent, window, cx| {
                if let Some(direction) = warpui_kit_core::pane_nav::direction(event)
                    && this
                        .pane_nav
                        .move_from(&this.board_focus, direction, window, cx)
                {
                    cx.stop_propagation();
                }
            }))
            .child(body)
            .into_any_element()
    }

    /// The Settings section: this window's own knobs, one group at a time. The
    /// last group is the About page the rail used to carry, composed from
    /// [`crate::ui::about`] rather than by the settings entity: the license
    /// dialog is the window's, over the whole surface. The page carries its own
    /// list (the installed family) and needs the section's whole width, so the
    /// settings group list makes way for it.
    fn render_settings_detail(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        // The one title-bar query, as this section applies it: view state only.
        // The group list narrowed by the same string and this screen's rows
        // cannot disagree because both read `SettingsGroup::search_text`.
        let pane = if self.settings_group == SettingsGroup::About {
            self.render_about(window, cx)
        } else {
            self.screens
                .show_settings(self.settings_group, &self.query, cx);
            self.screens.render(Screen::Settings)
        };
        // The section's keyboard target: `focus_screen` parks focus on
        // `board_focus`, so the window's actions (Ctrl/Cmd+K, Back, Ctrl+\)
        // dispatch while Settings is showing. Without a rendered node for the
        // handle the keystroke has nowhere to start, and `Ctrl+K` — the field's
        // promise on this section — would silently do nothing.
        self.pane_nav.register(&self.board_focus);
        div()
            .flex()
            .flex_col()
            .flex_1()
            .min_w_0()
            .min_h_0()
            .track_focus(&self.board_focus)
            .on_key_down(cx.listener(|this, event: &gpui::KeyDownEvent, window, cx| {
                if let Some(direction) = warpui_kit_core::pane_nav::direction(event)
                    && this
                        .pane_nav
                        .move_from(&this.board_focus, direction, window, cx)
                {
                    cx.stop_propagation();
                }
            }))
            .child(pane)
            .into_any_element()
    }

    /// The Settings section's list: its groups, the selected one lifted.
    fn render_settings_list(&self, cx: &mut Context<Self>) -> AnyElement {
        let width = shell::clamp_list_width(self.list_width);
        let mut rows = div()
            .id("flow-settings-list-scroll")
            .debug_selector(|| "flow-settings-list".into())
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .track_scroll(&self.rail_scroll);
        // The section's one filter: a non-empty query keeps only the groups
        // whose label, blurb or rows answer it; a group with no answer, and a
        // query no group answers, print the same honest line naming the query.
        let query = self.query.trim();
        let mut shown = 0usize;
        for group in SettingsGroup::ALL {
            let answers = crate::ui::search::matches(&group.search_text(), query);
            if !answers {
                continue;
            }
            shown += 1;
            let selected = self.settings_group == group;
            let group_index = SettingsGroup::ALL
                .iter()
                .position(|candidate| *candidate == group)
                .unwrap_or(0);
            let row_focus = &self.settings_group_focuses[group_index];
            let selector = format!("flow-settings-{}", group.key());
            let row = shell::list_row(SharedString::from(selector.clone()), selected)
                .debug_selector(move || selector.clone())
                .role(gpui::Role::Button)
                .aria_label(group.label())
                .aria_description(group.blurb())
                .track_focus(row_focus)
                .tab_index(0)
                .focus_visible(|style| style.bg(theme::raised()))
                .flex()
                .flex_col()
                .justify_center()
                .gap(px(2.))
                .h(px(theme::scaled(theme::ROW_HEIGHT)))
                .pr(px(16.))
                .py(px(10.))
                .border_b_1()
                .border_color(theme::hairline())
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.settings_group = group;
                    if group == SettingsGroup::About {
                        window.focus(&this.board_focus, cx);
                    }
                    cx.notify();
                }))
                .on_key_down(
                    cx.listener(move |this, event: &gpui::KeyDownEvent, window, cx| {
                        if matches!(event.keystroke.key.as_str(), "enter" | "space" | " ") {
                            this.settings_group = group;
                            if group == SettingsGroup::About {
                                window.focus(&this.board_focus, cx);
                            }
                            cx.notify();
                            cx.stop_propagation();
                        }
                    }),
                )
                .child(
                    div()
                        .text_size(px(theme::font_name()))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(theme::text())
                        .child(group.label()),
                )
                .child(
                    div()
                        .text_size(px(theme::font_sub()))
                        .text_color(theme::text_muted())
                        .child(group.blurb()),
                );
            rows = rows.child(row);
        }
        if shown == 0 {
            rows = rows.child(crate::ui::screens::settings::settings_empty_line(
                query,
                "flow-settings-empty",
            ));
        }
        shell::list_pane(width)
            .debug_selector(|| "flow-list".into())
            .child(
                div()
                    .flex_shrink_0()
                    .px(px(16.))
                    .pt(px(15.))
                    .pb(px(12.))
                    .border_b_1()
                    .border_color(theme::hairline())
                    .child(
                        div()
                            .text_size(px(theme::font_list_title()))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(theme::text())
                            .child("Settings"),
                    ),
            )
            .child(rows)
            .into_any_element()
    }

    /// The detail with no run open: one honest line and the two ways forward,
    /// never placeholder text.
    pub(crate) fn render_no_run(&self) -> AnyElement {
        div()
            .id("flow-no-run")
            .debug_selector(|| "flow-no-run".into())
            .flex()
            .flex_1()
            .w_full()
            .h_full()
            .items_center()
            .justify_center()
            .p(px(theme::scaled(shell::DETAIL_PADDING)))
            .child(
                div()
                    .w(px(360.))
                    .flex()
                    .flex_col()
                    .gap(px(6.))
                    .child(
                        div()
                            .text_size(px(theme::font_heading()))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(theme::text())
                            .child("No run open"),
                    )
                    .child(
                        div()
                            .text_size(px(theme::font_body()))
                            .text_color(theme::text_dim())
                            .child(
                                "Pick a run in the list beside this pane. The engine owns its \
                                 folder while it drives; everything it wrote is on the run's tabs.",
                            ),
                    ),
            )
            .into_any_element()
    }
}

// ---- small rendering helpers ----------------------------------------------

/// The workflow name a run record names: `run.md`'s `workflow@revision` without
/// the revision, or the bare name. `None` when the record names no workflow.
fn run_workflow_name(workflow: &str) -> Option<String> {
    let name = workflow
        .rsplit_once('@')
        .map_or(workflow, |(name, _)| name)
        .trim();
    (!name.is_empty() && name != "—").then(|| name.to_owned())
}

/// The revision in `run.md`'s `workflow@revision` label, when it names one.
fn run_workflow_revision(workflow: &str) -> Option<u32> {
    workflow.rsplit_once('@')?.1.trim().parse().ok()
}

/// Whether a repository flow answers to the run's workflow name: its identity
/// (the legacy flow's embedded name or a named flow's id) or its parsed graph
/// name.
fn flow_matches_name(flow: &FlowView, name: &str) -> bool {
    flow.id.as_deref() == Some(name)
        || flow.graph.as_ref().is_some_and(|graph| graph.name == name)
        || matches!(flow.flow_ref(), Some(FlowRef::Named(id)) if id == name)
}

/// The honest problem summary for a route whose flow or repository left the
/// scan: the flow's slot identity is kept for the header, but there is no
/// graph, revision or fabricated count.
fn missing_flow_view(route: &FlowRoute, problem: &str) -> FlowView {
    let (source, id) = match &route.flow {
        Some(FlowRef::Legacy) => (FlowSource::Legacy, None),
        Some(FlowRef::Named(id)) => (FlowSource::Named, Some(id.clone())),
        // An unreadable legacy file has no slot identity. Mark it so
        // `show_flow_view` reports the unavailable slot rather than opening the
        // legacy default.
        None => (FlowSource::Named, None),
    };
    FlowView {
        id,
        source,
        path: route.path.clone(),
        revision: None,
        graph: None,
        steps: 0,
        gates: 0,
        problem: Some(problem.to_owned()),
    }
}

/// A repository's name: the last segment of its path, which is what the runs
/// list, the detail's head and a debug selector call it.
pub(crate) fn repo_label(path: &Path) -> String {
    path.file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .filter(|name| !name.is_empty())
        .unwrap_or_else(|| path.display().to_string())
}

pub(crate) fn tag(text: String) -> AnyElement {
    div()
        .flex()
        .items_center()
        .h(px(20.))
        .px(px(6.))
        .rounded(px(6.))
        .border_1()
        .border_color(theme::border_light())
        .bg(theme::raised())
        .font_family(theme::code_font())
        .text_size(px(theme::font_micro()))
        .text_color(theme::text_muted())
        .max_w(px(150.))
        .truncate()
        .child(text)
        .into_any_element()
}

pub(crate) fn ensure_document(
    slot: &mut Option<DocSlot>,
    key: &RunKey,
    source: String,
    base_dir: Option<PathBuf>,
    window: &mut Window,
    cx: &mut Context<FlowApp>,
) -> Option<Entity<LiveEditorState>> {
    let current = slot
        .as_ref()
        .is_some_and(|slot| slot.shows(key, &source, base_dir.as_deref()));
    if !current {
        let editor =
            warpui_kit_markdown::read_only_document(SharedString::from(source.clone()), window, cx);
        if let Some(dir) = base_dir.clone() {
            editor.update(cx, |state, cx| state.set_base_dir(Some(dir), cx));
        }
        *slot = Some(DocSlot {
            key: key.clone(),
            source,
            base_dir,
            editor,
        });
    }
    slot.as_ref().map(|slot| slot.editor.clone())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_unchanged_poll_keeps_the_frame() {
        // The scan loop used to set the "reading" flag and `notify` on every
        // two-second tick. That made `adopt_snapshot`'s early return
        // unreachable, so the whole window repainted forever for a board that
        // had not moved. Only a transition may ask for a frame: arming once and
        // clearing once per reading is two notifies, not one every tick.
        let mut scanning = false;
        let mut notifies = 0;
        // The loop arms the flag once, when it starts.
        if FlowApp::scanning_changed(&mut scanning, true) {
            notifies += 1;
        }
        for _ in 0..10 {
            // Ten two-second ticks: the loop no longer touches the flag.
            assert!(
                !FlowApp::scanning_changed(&mut scanning, true),
                "a tick repainted the window"
            );
        }
        // The reading lands and clears it.
        if FlowApp::scanning_changed(&mut scanning, false) {
            notifies += 1;
        }
        assert_eq!(notifies, 2, "one arm and one clear, not one per tick");
        assert!(!scanning);
    }
}
