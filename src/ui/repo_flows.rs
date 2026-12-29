//! The repository flow view: its own page header, the landing body, the
//! inline **New flow** composer and the flow cards.
//!
//! The landing body reads in the approved order (decision D3, `Needs you →
//! Open in → Status → Flows`):
//!
//! - **Needs you** (`flow-repo-needs-you`) — one row per run in Waiting or
//!   Blocked (`title · step · age`, the same [`crate::store::Column::is_attention`]
//!   predicate the list row and the board lane read), each a button that emits
//!   [`RepoFlowsEvent::OpenRun`] for that run, plus one informational
//!   `uncommitted changes` row when the working tree is dirty. When nothing
//!   needs a person the card says so in the same shape (`Nothing needs you ·
//!   N flows · clean`).
//! - **Open in** (`flow-repo-open-in`) — Station and folder: the one
//!   **Open in Station** verb and the folder path with Copy folder path.
//! - **Status** (`flow-repo-status`) — the repository facts strip, moved from
//!   the page's first element to a reference card under the two action cards.
//! - **Flows** — the composer and the existing flow cards.
//!
//! The view is a standalone GPUI entity composed for Task 16's repository
//! route. It owns the repository's `RepoView` snapshot, the facts strip and
//! the composer's open/closed placement; it never routes (it emits events for
//! the integration), never edits a flow file, never scans the repository and
//! never reads the filesystem, git or a README inside render:
//!
//! - The **page header** carries a plain **Back to repositories** link, the
//!   repository name as the title, a flow-icon count line and, only while the
//!   composer is closed, the primary **New flow** button. Back emits
//!   [`RepoFlowsEvent::BackToRepositories`]; the integration lands on the Runs
//!   board with All Repos scope and pushes the view it leaves.
//!
//! - The **Status** card renders the selected repository's real
//!   [`crate::repo_facts`] reading. The blocking probe runs on the background
//!   executor behind [`FactsProvider`]'s generation guard, after the
//!   deterministic [`FACTS_SETTLE_DELAY`] window; a headless probe advances the
//!   executor clock by that delay and then pumps until the reading settles.
//!   Loading, ready and error are honest states. The ready strip has one row
//!   with the folder path, branch, working-tree and (when meaningful) sync
//!   pills, and a second row with owner/repo, language/build and last commit.
//!   The README is not painted in this view at all; a non-git folder reports
//!   the same note as the Add page and only its real file facts
//!   (language/build). The strip keeps the `flow-repo-flows-facts` selector
//!   inside the Status card. **Open in Station** lives once, in the Open in
//!   card, and never in the facts strip.
//! - The **flow cards** come from the scanned [`RepoView::flows`] and are
//!   rendered from that snapshot only. A card shows the flow's name/id,
//!   steps/gates, the chip chain derived from its valid graph and an honest
//!   problem state for a broken or unreadable flow. The `.flow/...` source
//!   file stays in the accessible name, never painted as a separate row.
//!   Cards are keyboard-reachable buttons with stable `flow-repo-card-*`
//!   selectors; clicking or pressing Enter/Space selects the card and emits
//!   [`RepoFlowsEvent::OpenFlow`]. There are no edit or save controls.
//! - The **New flow** action sits at the right of the page header while the
//!   composer is closed. Opening it embeds the [`FlowCompose`] entity above
//!   the cards. This view owns one `FlowCompose` entity and builds it in
//!   [`RepoFlowsView::new`] from the same snapshot and the injected
//!   `Arc<dyn Authoring>`. With zero flows the composer starts expanded and
//!   the prompt takes focus. The cards remain rendered while the composer is
//!   composing, generating, showing a draft or reporting an error. With no
//!   flows the quiet "No flows yet." line sits under the composer.
//! - The view subscribes to [`FlowComposeEvent`]:
//!   - `Added` closes the composer, clears its transient state and emits
//!     [`RepoFlowsEvent::FlowAdded`] with the engine's slot identity and path.
//!     The view cannot derive a flow graph from that event, so the parent
//!     refreshes its scan and calls [`RepoFlowsView::set_snapshot`]; the new
//!     card appears from that snapshot. The event is emitted immediately so an
//!     integration can start the refresh without waiting for a poll.
//!   - `Closed` (Cancel) hides and resets the composer; the prompt, example and
//!     draft are already cleared by the composer.
//!   - `ExampleChanged` mirrors the transient `repo / flow` label into
//!     [`RepoFlowsView::example_label`]. The composer paints the label itself;
//!     the mirror is for the parent and probes.
//!
//! # Embedding (Task 16)
//!
//! ```ignore
//! let view = cx.new(|cx| {
//!     RepoFlowsView::new(&snapshot, &repo.path, authoring.clone(), window, cx)
//! });
//! cx.subscribe(&view, move |app, _, event: &RepoFlowsEvent, cx| match event {
//!     RepoFlowsEvent::OpenFlow { repo, flow, path } => app.open_flow_detail(repo, flow, path, cx),
//!     RepoFlowsEvent::FlowAdded { repo, .. } => app.refresh_repo_flows(repo, cx),
//! })
//! .detach();
//! ```
//!
//! `BackToRepositories` is the third event: the parent lands on the Runs
//! board with All Repos scope through `FlowApp::open_runs_board_all_repos`,
//! pushing the view being left once so the title-bar Back restores it.
//!
//! - `new` builds the view for the selected repository, auto-opening the
//!   composer when it has no flows and focusing the prompt.
//! - [`RepoFlowsView::set_snapshot`] is the scan-refresh seam for the same
//!   repository: it updates cards/facts and calls
//!   [`FlowCompose::set_snapshot`], which keeps the prompt, selected example,
//!   error and draft. The selected card survives when its flow still exists.
//! - [`RepoFlowsView::show_repo`] switches repositories (resetting the
//!   composer, selection, example label and facts and auto-opening the
//!   composer for a newly selected no-flow repository) while taking the window
//!   needed to focus the prompt.
//! - [`RepoFlowsView::reset`] is the leave seam: it cancels an active
//!   authoring job, drops an unsaved draft, closes the composer, clears the
//!   selection/example mirror and drops the facts state. Call it when leaving
//!   the repository route.
//! - [`RepoFlowsView::open_composer`] / [`RepoFlowsView::close_composer`] /
//!   [`RepoFlowsView::select_flow`] let the integration mirror its own actions;
//!   [`RepoFlowsView::composer_open`] is the guard for Ctrl-K focus rules (the
//!   composer owns the prompt field while open).
//! - The parent keeps the `flow-repo-detail` wrapper but wraps only the
//!   flow-scoped editor under the old repository head; the repository flow
//!   view draws its own header. Flow detail draws its own too.
//!
//! # Stable debug selectors
//!
//! - `flow-repo-flows` (root), `flow-repo-flows-header`,
//!   `flow-repo-flows-back`, `flow-repo-flows-title`, `flow-repo-flows-meta`,
//!   `flow-repo-flows-count`, `flow-repo-flows-new`, `flow-repo-flows-scroll`,
//!   `flow-repo-flows-missing`
//! - `flow-repo-flows-facts`, `flow-repo-flows-facts-loading`,
//!   `flow-repo-flows-facts-ready`, `flow-repo-flows-facts-error`,
//!   `flow-repo-flows-facts-idle`, `flow-repo-flows-non-git`,
//!   `flow-repo-station`, `flow-repo-flows-fact-<key>` (`root`, `branch`,
//!   `tree`, `sync`, `remote`, `language`, `commit`)
//! - `flow-repo-needs-you`, `flow-repo-needs-you-nothing`,
//!   `flow-repo-needs-you-dirty`, `flow-repo-card-needs-you-<run>` (the run's
//!   issue folder name, slugged; a duplicate gets `-2`, `-3`, …),
//!   `flow-repo-open-in`, `flow-repo-folder`, `flow-repo-status`
//! - `flow-repo-flows-problem`, `flow-repo-flows-empty`,
//!   `flow-repo-flows-compose`, `flow-repo-flows-cards`,
//!   `flow-repo-empty-example`, `flow-repo-empty-create-default`
//! - `flow-repo-card-<key>` (a flow id, else its file stem, slugged; a
//!   duplicate gets `-2`, `-3`, …), with `-name`, `-meta`, `-chain`,
//!   and `-problem` children
//! - the embedded composer keeps its own `flow-compose-*` selectors
//!
//! A card's accessible name is `Open flow <name>, <steps/gates or problem>,
//! <source file>` and gains `, selected` while it is the selected card.

use std::cell::RefCell;
use std::collections::{BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use gpui::prelude::*;
use gpui::{
    Anchor, AnyElement, Bounds, ClipboardItem, Context, Entity, EventEmitter, FocusHandle,
    Focusable, FontWeight, IntoElement, KeyDownEvent, MouseButton, Pixels, Render, Role,
    SharedString, Window, anchored, deferred, div, point, px, relative,
};
use gpui_kit::TestSupportExt as _;
use gpui_kit::base::ElementExt as _;
use gpui_kit::component::input::{InputEvent, InputState, TextareaState};
use warp_flow_core::flows::{self, DeleteFlowOptions, FlowRef, MAX_ID_LEN, PinnedRun, flow_path};
use warp_flow_core::gc;
use warpui_kit_core::tooltip::tooltip_text;
use warpui_kit_core::{A11y as _, controls, field, icon, shell};

use crate::author_host::Authoring;
use crate::repo_facts::{
    self, Branch, FactsProvider, FactsRequest, FactsState, LanguageBuild, LastCommit, Remote,
    RepoFacts, Sync, WorkingTree,
};
use crate::store::{self, FlowView, RepoView, RunKey, Snapshot};
use crate::theme;
use crate::ui::flow_chain::render_chain;
use crate::ui::flow_compose::{FlowCompose, FlowComposeEvent};
use crate::ui::flow_facts::relative_flow_path;
use crate::ui::plural;
use crate::ui::repos_add::facts_note;

/// How long the repository view waits before starting the blocking facts probe.
///
/// A headless probe advances the executor clock by this delay (the test
/// scheduler only fires a timer when its clock moves), then pumps until the
/// facts strip leaves the loading state. The loading state is visible as soon
/// as the view is built; the flow cards render from the snapshot without
/// waiting for it.
pub const FACTS_SETTLE_DELAY: Duration = Duration::from_millis(200);

/// The widest the composer and the cards grow inside the scroll area, matching
/// the design's flow column; the header and the strip stay full width.
const CONTENT_MAX_WIDTH: f32 = 860.;

/// What the repository flow view asks its parent to do; the view itself routes
/// nothing and writes nothing.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RepoFlowsEvent {
    /// **Back to repositories** was pressed. The parent lands on the Runs
    /// board with All Repos scope and one history entry, so the title-bar
    /// Back returns to this repository view.
    BackToRepositories,
    /// A flow card was activated. `repo` is the configured repository path the
    /// view is showing; `flow` is the engine slot identity (the legacy slot or
    /// the named id) when the store knows it; `path` is the flow file the store
    /// read. The parent opens read-only Flow detail for that exact flow.
    OpenFlow {
        /// The configured repository path.
        repo: PathBuf,
        /// The engine slot identity, when known.
        flow: Option<FlowRef>,
        /// The flow file the store read.
        path: PathBuf,
    },
    /// **Create from default menu** on a repository with no flows: the parent
    /// opens the flow-scoped editor on the legacy slot, where Save writes the
    /// shipped default menu as the first revision. No Agent session is
    /// involved and nothing is written until Save.
    CreateFirstFlow {
        /// The configured repository path.
        repo: PathBuf,
    },
    /// A **Needs you** row for a waiting/blocked run was activated. `key` is
    /// the run's identity in the store (its configured repository path and
    /// issue folder id). The parent opens that run with `FlowApp::open_run`,
    /// which pushes the repository view once so Back returns to it.
    OpenRun {
        /// The run's identity: configured repository path and issue folder.
        key: RunKey,
    },
    /// A flow was added or changed, or a flow was removed, through the
    /// engine's own flow-set API. Originally emitted by the composer's Add;
    /// lifecycle actions (rename, duplicate, import, delete) also emit it as
    /// the parent's launch/refresh seam, with the affected flow's identity
    /// and path. The parent refreshes its scan and calls
    /// [`RepoFlowsView::set_snapshot`] so the cards reflect the store; the
    /// view cannot build a card from this event alone because it carries no
    /// graph.
    FlowAdded {
        /// The repository root the flow was written in.
        repo: PathBuf,
        /// The new flow's identity, equal to its `Workflow.name`.
        id: String,
        /// The engine slot identity the new flow occupies.
        flow: FlowRef,
        /// The file the engine wrote.
        path: PathBuf,
    },
}

/// One open flow-card overflow menu.
#[derive(Clone, Debug)]
struct FlowMenuState {
    /// The flow file the menu belongs to.
    path: PathBuf,
    /// The slot identity of the flow, when known.
    flow: Option<FlowRef>,
    /// The flow's readable name/id, for titles and messages.
    id: Option<String>,
    /// Where the menu is anchored (the trigger's bottom-right in window coords).
    at: gpui::Point<Pixels>,
}

/// The policy files and agent ids a delete dialog shows as consequences.
#[derive(Clone, Debug)]
struct PolicyEntry {
    path: PathBuf,
    agent: String,
}

/// The one lifecycle dialog open over the repository view.
#[derive(Clone)]
enum FlowDialog {
    Rename {
        flow: FlowRef,
        old_id: String,
        input: Entity<InputState>,
        error: Option<String>,
    },
    Duplicate {
        source: FlowRef,
        old_id: String,
        input: Entity<InputState>,
        error: Option<String>,
    },
    Import {
        path_input: Entity<InputState>,
        toml_input: Entity<TextareaState>,
        replace: bool,
        error: Option<String>,
    },
    Export {
        id: String,
        path: PathBuf,
        text: String,
        error: Option<String>,
        notice: Option<String>,
    },
    Delete {
        flow: FlowRef,
        id: String,
        path: PathBuf,
        pins: Vec<PinnedRun>,
        policies: Vec<PolicyEntry>,
        agents: Vec<String>,
        remove_policy: bool,
        remove_machine: bool,
        busy: bool,
        blocked: Option<String>,
        error: Option<String>,
    },
    DebrisClean {
        ids: Vec<String>,
        labels: Vec<String>,
    },
}

/// The debris card's scan and clean state.
#[derive(Clone, Debug)]
enum DebrisState {
    /// Nothing has been scanned yet.
    Idle,
    /// A read-only scan is running.
    Loading,
    /// The latest scan, its selection and any clean result.
    Ready {
        report: gc::GcReport,
        selected: BTreeSet<String>,
        busy: bool,
        error: Option<String>,
        notice: Option<String>,
    },
    /// The scan itself failed.
    Error { message: String },
}

/// The repository flow view entity: facts strip, inline composer and cards.
pub struct RepoFlowsView {
    /// The last scanned snapshot; every card is derived from it in render.
    snapshot: Snapshot,
    /// The configured path of the repository this view is showing.
    repo_path: PathBuf,
    /// The embedded inline composer. It is always alive; only its open state
    /// decides whether the card is drawn.
    compose: Entity<FlowCompose>,
    /// Whether the composer card is currently shown above the cards.
    compose_open: bool,
    /// The flow card the person last activated, while that flow still exists in
    /// the snapshot. Kept across unchanged refreshes and cleared when its flow
    /// disappears or the repository is left.
    selected_flow: Option<PathBuf>,
    /// The transient `repo / flow` mirror of the composer's example selection.
    example_label: Option<String>,
    /// The facts cache and generation guard for this view.
    facts: FactsProvider,
    /// The view's own facts-request generation, so a delayed probe never starts
    /// for a repository the person already left.
    settle: u64,
    /// The root focus fallback used when a dialog or menu closes.
    root_focus: FocusHandle,
    /// The open flow-card overflow menu, if any.
    flow_menu: Option<FlowMenuState>,
    /// The trigger focus of the card whose menu is open, so Esc and a
    /// cancelled dialog return focus there.
    flow_menu_trigger: Option<FocusHandle>,
    /// Per-card overflow-trigger focus stops (a flow file path keys them).
    flow_triggers: HashMap<PathBuf, FocusHandle>,
    /// The menu's row focus stops, handed out in render order.
    flow_menu_rows: Vec<FocusHandle>,
    /// The latest layout bounds of each card's overflow trigger.
    trigger_bounds: Rc<RefCell<HashMap<PathBuf, Bounds<Pixels>>>>,
    /// The open lifecycle dialog, if any.
    dialog: Option<FlowDialog>,
    /// Focus fallback for dialogs without an input.
    dialog_focus: FocusHandle,
    /// A transient notice from the last successful lifecycle action.
    lifecycle_notice: Option<String>,
    /// Debris scan/clean state and its generation guard.
    debris: DebrisState,
    debris_gen: u64,
}

impl RepoFlowsView {
    /// Build the repository flow view for `repo` from `snapshot`, with the
    /// injected authoring host the composer will use for an explicit Generate.
    ///
    /// The composer starts expanded when `repo` exists in `snapshot` and has
    /// zero flows, and its prompt takes focus. A repository that is already
    /// absent from the snapshot renders the honest missing state and does not
    /// start a composer. The facts probe starts loading immediately but runs
    /// off the UI thread after [`FACTS_SETTLE_DELAY`]; flow cards never wait
    /// on it.
    pub fn new(
        snapshot: &Snapshot,
        repo: &Path,
        authoring: Arc<dyn Authoring>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let snapshot = snapshot.clone();
        let repo_path = repo.to_path_buf();
        let compose =
            cx.new(|cx| FlowCompose::from_snapshot(&snapshot, &repo_path, authoring, window, cx));
        cx.subscribe(&compose, |this, _compose, event: &FlowComposeEvent, cx| {
            this.compose_event(event, cx);
        })
        .detach();
        let has_repo = snapshot.repo(&repo_path).is_some();
        let has_flows = snapshot
            .repo(&repo_path)
            .is_some_and(|view| view.flow_count() > 0);
        let compose_open = has_repo && !has_flows;
        let mut view = Self {
            snapshot,
            repo_path,
            compose,
            compose_open,
            selected_flow: None,
            example_label: None,
            facts: FactsProvider::new(),
            settle: 0,
            root_focus: cx.focus_handle(),
            flow_menu: None,
            flow_menu_trigger: None,
            flow_triggers: HashMap::new(),
            flow_menu_rows: (0..6).map(|_| cx.focus_handle()).collect(),
            trigger_bounds: Rc::new(RefCell::new(HashMap::new())),
            dialog: None,
            dialog_focus: cx.focus_handle(),
            lifecycle_notice: None,
            debris: DebrisState::Idle,
            debris_gen: 0,
        };
        view.request_facts(cx);
        if compose_open {
            view.offer_default_prompt(cx);
            let compose = view.compose.clone();
            compose.update(cx, |compose, cx| compose.focus_prompt(window, cx));
        }
        if has_repo {
            view.request_debris(cx);
        }
        view
    }

    /// Offer the design's suggested prompt for this repository as a chip: a
    /// first flow names the repository, an existing flow names the flow to
    /// build on. A missing repository offers nothing. The chip is never the
    /// field's value; the prompt stays empty until the person takes it.
    fn offer_default_prompt(&self, cx: &mut Context<Self>) {
        let Some(repo) = self.snapshot.repo(&self.repo_path) else {
            return;
        };
        let repo_name = crate::ui::window::repo_label(&self.repo_path);
        let flow_name = repo
            .flows
            .iter()
            .find(|flow| flow.is_valid())
            .or_else(|| repo.flows.first())
            .map(FlowView::label);
        let compose = self.compose.clone();
        compose.update(cx, |compose, cx| {
            compose.offer_suggested_prompt(&repo_name, flow_name.as_deref());
            cx.notify();
        });
    }

    /// The configured path of the repository this view shows.
    pub fn repo_path(&self) -> &Path {
        &self.repo_path
    }

    /// Whether the inline composer card is currently shown. Task 16 uses this
    /// as part of its Ctrl-K focus guard: the composer owns the prompt field
    /// while it is open.
    pub fn composer_open(&self) -> bool {
        self.compose_open
    }

    /// The mirrored transient `repo / flow` label of the selected example, or
    /// `None` when no example is selected. The composer paints the label
    /// itself; this is the view's copy for the parent and probes.
    pub fn example_label(&self) -> Option<&str> {
        self.example_label.as_deref()
    }

    /// The card the person last activated, while that flow still exists.
    pub fn selected_flow(&self) -> Option<&Path> {
        self.selected_flow.as_deref()
    }

    /// Mirror a flow selection made by the integration (for example when Back
    /// returns to the repository view from Flow detail).
    pub fn select_flow(&mut self, path: &Path, cx: &mut Context<Self>) {
        self.selected_flow = Some(path.to_path_buf());
        cx.notify();
    }

    /// The ready facts reading, for a parent that wants to seed another panel
    /// or a probe. `None` while loading or after an error.
    pub fn facts_for_probe(&self) -> Option<RepoFacts> {
        self.facts.state().and_then(FactsState::ready).cloned()
    }

    /// The current facts state, for the headless probe.
    #[doc(hidden)]
    pub fn facts_state_for_probe(&self) -> Option<FactsState> {
        self.facts.state().cloned()
    }

    /// The embedded composer entity, for the headless probe that scripts its
    /// events without generating a draft (Task 14 owns generation tests).
    #[doc(hidden)]
    pub fn composer_for_probe(&self) -> &Entity<FlowCompose> {
        &self.compose
    }

    /// The selected debris item ids while the debris card is ready.
    #[doc(hidden)]
    pub fn debris_selected_for_probe(&self) -> Option<Vec<String>> {
        match &self.debris {
            DebrisState::Ready { selected, .. } => Some(selected.iter().cloned().collect()),
            _ => None,
        }
    }

    /// Replace the import dialog's TOML text directly, for the headless probe
    /// (typing a whole multi-line graph is slow and flaky).
    #[doc(hidden)]
    pub fn set_import_toml_for_probe(
        &mut self,
        text: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(FlowDialog::Import { toml_input, .. }) = &self.dialog {
            toml_input.update(cx, |state, cx| state.set_value(text.to_owned(), window, cx));
            cx.notify();
        }
    }

    /// Whether a lifecycle modal is open, for the headless probe.
    #[doc(hidden)]
    pub fn dialog_open_for_probe(&self) -> bool {
        self.dialog.is_some()
    }

    /// Open the inline composer and put focus in its prompt. A no-op when it is
    /// already open.
    pub fn open_composer(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.compose_open {
            return;
        }
        self.compose_open = true;
        self.offer_default_prompt(cx);
        let compose = self.compose.clone();
        compose.update(cx, |compose, cx| compose.focus_prompt(window, cx));
        cx.notify();
    }

    /// Close the inline composer, resetting the composer's prompt, selection
    /// and draft. The composer's own Cancel emits `FlowComposeEvent::Closed`,
    /// which calls this through the subscription as well.
    pub fn close_composer(&mut self, cx: &mut Context<Self>) {
        if !self.compose_open {
            return;
        }
        self.compose_open = false;
        self.example_label = None;
        let compose = self.compose.clone();
        compose.update(cx, |compose, cx| compose.reset(cx));
        cx.notify();
    }

    /// Update the view from a new scan for the same repository. Cards and facts
    /// refresh from the snapshot; the composer keeps its prompt, example,
    /// error and draft through [`FlowCompose::set_snapshot`]; the selected card
    /// survives while its flow still exists.
    pub fn set_snapshot(&mut self, snapshot: &Snapshot, cx: &mut Context<Self>) {
        self.snapshot = snapshot.clone();
        self.prune_selection();
        let repo_path = self.repo_path.clone();
        self.compose.update(cx, |compose, cx| {
            compose.set_snapshot(snapshot, &repo_path, cx);
        });
        self.request_facts(cx);
        cx.notify();
    }

    /// Switch the view to another repository (or reselect the same one).
    ///
    /// A different repository leaves the old one: the composer is reset (an
    /// active authoring job is cancelled and an unsaved draft dropped), the
    /// selected card and example mirror are cleared, the facts state is reset
    /// and a no-flow repository starts with the composer expanded and focused.
    /// Reselecting the same repository behaves as a refresh.
    pub fn show_repo(
        &mut self,
        snapshot: &Snapshot,
        repo: &Path,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let changed = self.repo_path != repo;
        if changed {
            let compose = self.compose.clone();
            compose.update(cx, |compose, cx| compose.reset(cx));
            self.repo_path = repo.to_path_buf();
            self.compose_open = false;
            self.selected_flow = None;
            self.example_label = None;
            self.facts.clear();
            self.settle = self.settle.wrapping_add(1);
            self.flow_menu = None;
            self.flow_menu_trigger = None;
            self.dialog = None;
            self.lifecycle_notice = None;
            self.debris_gen = self.debris_gen.wrapping_add(1);
            self.debris = DebrisState::Idle;
            self.trigger_bounds.borrow_mut().clear();
        }
        self.snapshot = snapshot.clone();
        self.prune_selection();
        let repo_path = self.repo_path.clone();
        self.compose.update(cx, |compose, cx| {
            compose.set_snapshot(snapshot, &repo_path, cx);
        });
        let has_repo = snapshot.repo(&self.repo_path).is_some();
        let has_flows = snapshot
            .repo(&self.repo_path)
            .is_some_and(|view| view.flow_count() > 0);
        if changed {
            self.compose_open = has_repo && !has_flows;
        }
        self.request_facts(cx);
        if changed && self.compose_open {
            self.offer_default_prompt(cx);
            let compose = self.compose.clone();
            compose.update(cx, |compose, cx| compose.focus_prompt(window, cx));
        }
        if changed && has_repo {
            self.request_debris(cx);
        }
        cx.notify();
    }

    /// Leave the repository: cancel an active authoring job, drop an unsaved
    /// draft, close the composer, clear the selection/mirror and drop the facts
    /// state. Call this when leaving the repository route; the composer's
    /// transient state never survives a repository leave.
    pub fn reset(&mut self, cx: &mut Context<Self>) {
        let compose = self.compose.clone();
        compose.update(cx, |compose, cx| compose.reset(cx));
        self.compose_open = false;
        self.selected_flow = None;
        self.example_label = None;
        self.facts.clear();
        self.settle = self.settle.wrapping_add(1);
        self.flow_menu = None;
        self.flow_menu_trigger = None;
        self.dialog = None;
        self.lifecycle_notice = None;
        self.debris_gen = self.debris_gen.wrapping_add(1);
        self.debris = DebrisState::Idle;
        self.trigger_bounds.borrow_mut().clear();
        cx.notify();
    }

    /// Drop a selected card whose flow left the snapshot.
    fn prune_selection(&mut self) {
        let Some(selected) = self.selected_flow.as_deref() else {
            return;
        };
        let still_there = self
            .snapshot
            .repo(&self.repo_path)
            .is_some_and(|repo| repo.flows.iter().any(|flow| flow.path == selected));
        if !still_there {
            self.selected_flow = None;
        }
    }

    /// Ask the facts provider for the current repository's reading and, when it
    /// needs a probe, run the blocking probe on the background executor after
    /// the settle window. The view's own generation and the provider token both
    /// guard the answer, so a late probe for an old repository cannot repaint
    /// the strip. An in-flight probe for the same repository is left to finish.
    fn request_facts(&mut self, cx: &mut Context<Self>) {
        let path = self.repo_path.clone();
        let same_path = self
            .facts
            .state()
            .is_some_and(|state| store::same_path(state.path(), &path));
        if same_path && matches!(self.facts.state(), Some(FactsState::Loading { .. })) {
            return;
        }
        self.settle = self.settle.wrapping_add(1);
        let settle = self.settle;
        match self.facts.request(&path) {
            FactsRequest::Ready(_) => {}
            FactsRequest::Probe { token, path } => {
                cx.spawn(async move |this, cx| {
                    cx.background_executor().timer(FACTS_SETTLE_DELAY).await;
                    let still_current = this
                        .update(cx, |view, _| view.settle == settle)
                        .unwrap_or(false);
                    if !still_current {
                        return;
                    }
                    let result = cx
                        .background_executor()
                        .spawn(async move { repo_facts::probe(&path) })
                        .await;
                    let _ = this.update(cx, |view, cx| {
                        if view.settle == settle && view.facts.complete(token, result) {
                            cx.notify();
                        }
                    });
                })
                .detach();
            }
        }
    }

    /// React to the embedded composer's events.
    fn compose_event(&mut self, event: &FlowComposeEvent, cx: &mut Context<Self>) {
        match event {
            FlowComposeEvent::ExampleChanged(label) => {
                self.example_label = label.clone();
                cx.notify();
            }
            FlowComposeEvent::Closed => {
                self.compose_open = false;
                self.example_label = None;
                let compose = self.compose.clone();
                compose.update(cx, |compose, cx| compose.reset(cx));
                cx.notify();
            }
            FlowComposeEvent::Added {
                repo,
                id,
                flow,
                path,
            } => {
                self.compose_open = false;
                self.example_label = None;
                let compose = self.compose.clone();
                compose.update(cx, |compose, cx| compose.reset(cx));
                cx.emit(RepoFlowsEvent::FlowAdded {
                    repo: repo.clone(),
                    id: id.clone(),
                    flow: flow.clone(),
                    path: path.clone(),
                });
                cx.notify();
            }
        }
    }

    /// Activate a flow card: remember it as the selected card and ask the
    /// parent to open Flow detail for that exact flow.
    fn open_flow(&mut self, flow: Option<FlowRef>, path: PathBuf, cx: &mut Context<Self>) {
        self.selected_flow = Some(path.clone());
        cx.emit(RepoFlowsEvent::OpenFlow {
            repo: self.repo_path.clone(),
            flow,
            path,
        });
        cx.notify();
    }

    // ---- lifecycle and debris actions --------------------------------------

    /// Open the card overflow menu at the trigger's own bounds and focus its
    /// first row, so the keyboard reaches every action and Esc returns focus
    /// to the trigger.
    fn open_flow_menu(
        &mut self,
        path: PathBuf,
        flow: FlowRef,
        id: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let at = self
            .trigger_bounds
            .borrow()
            .get(&path)
            .map(|bounds| point(bounds.right(), bounds.bottom() + px(theme::scaled(4.))))
            .unwrap_or_else(|| point(px(420.), px(180.)));
        self.flow_menu_trigger = self.flow_triggers.get(&path).cloned();
        self.flow_menu = Some(FlowMenuState {
            path,
            flow: Some(flow),
            id,
            at,
        });
        if let Some(handle) = self.flow_menu_rows.first().cloned() {
            window.focus(&handle, cx);
        }
        cx.notify();
    }

    /// Close the flow menu and return focus to the card trigger that opened it.
    fn close_flow_menu(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.flow_menu.take().is_some() {
            if let Some(trigger) = self.flow_menu_trigger.take() {
                window.focus(&trigger, cx);
            }
            cx.notify();
        }
    }

    /// Close the flow menu without moving focus (a row opened a dialog or an
    /// outside click dismissed it).
    fn dismiss_flow_menu(&mut self, cx: &mut Context<Self>) {
        if self.flow_menu.take().is_some() {
            self.flow_menu_trigger = None;
            cx.notify();
        }
    }

    /// Focus one rendered menu row.
    fn focus_menu_row(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(handle) = self.flow_menu_rows.get(index).cloned() {
            window.focus(&handle, cx);
        }
    }

    /// Move focus to the next/previous rendered menu row, wrapping around the
    /// five actions a card menu always draws.
    fn move_menu_row(
        &mut self,
        index: usize,
        forward: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let count = 5usize;
        let next = if forward {
            (index + 1) % count
        } else {
            (index + count - 1) % count
        };
        self.focus_menu_row(next, window, cx);
    }

    fn set_dialog_error(&mut self, message: String) {
        match &mut self.dialog {
            Some(FlowDialog::Rename { error, .. })
            | Some(FlowDialog::Duplicate { error, .. })
            | Some(FlowDialog::Import { error, .. })
            | Some(FlowDialog::Export { error, .. })
            | Some(FlowDialog::Delete { error, .. }) => *error = Some(message),
            Some(FlowDialog::DebrisClean { .. }) | None => {}
        }
    }

    fn close_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if matches!(&self.dialog, Some(FlowDialog::Delete { busy: true, .. })) {
            return;
        }
        if self.dialog.take().is_some() {
            window.focus(&self.root_focus, cx);
            cx.notify();
        }
    }

    fn begin_rename_dialog(
        &mut self,
        flow: FlowRef,
        old_id: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.dismiss_flow_menu(cx);
        let seed = old_id.clone();
        let input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("New flow id (lowercase letters, digits, hyphens)")
        });
        if !seed.is_empty() {
            input.update(cx, |state, cx| state.set_value(seed.clone(), window, cx));
        }
        cx.subscribe_in(&input, window, |this, _, event: &InputEvent, window, cx| {
            if matches!(
                event,
                InputEvent::PressEnter {
                    secondary: false,
                    shift: false
                }
            ) {
                this.submit_lifecycle_dialog(window, cx);
            }
        })
        .detach();
        let handle = input.read(cx).focus_handle(cx);
        window.focus(&handle, cx);
        self.lifecycle_notice = None;
        self.dialog = Some(FlowDialog::Rename {
            flow,
            old_id,
            input,
            error: None,
        });
        cx.notify();
    }

    fn begin_duplicate_dialog(
        &mut self,
        source: FlowRef,
        old_id: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.dismiss_flow_menu(cx);
        let seed = suggest_copy_id(&old_id);
        let input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("New flow id (lowercase letters, digits, hyphens)")
        });
        input.update(cx, |state, cx| state.set_value(seed, window, cx));
        cx.subscribe_in(&input, window, |this, _, event: &InputEvent, window, cx| {
            if matches!(
                event,
                InputEvent::PressEnter {
                    secondary: false,
                    shift: false
                }
            ) {
                this.submit_lifecycle_dialog(window, cx);
            }
        })
        .detach();
        let handle = input.read(cx).focus_handle(cx);
        window.focus(&handle, cx);
        self.lifecycle_notice = None;
        self.dialog = Some(FlowDialog::Duplicate {
            source,
            old_id,
            input,
            error: None,
        });
        cx.notify();
    }

    fn begin_import_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.dismiss_flow_menu(cx);
        let path_input =
            cx.new(|cx| InputState::new(window, cx).placeholder("Path to a .toml file (optional)"));
        let toml_input = cx.new(|cx| {
            TextareaState::new(window, cx)
                .rows(10)
                .placeholder("Paste flow TOML here…")
        });
        cx.subscribe_in(
            &path_input,
            window,
            |this, _, event: &InputEvent, window, cx| {
                if matches!(
                    event,
                    InputEvent::PressEnter {
                        secondary: false,
                        shift: false
                    }
                ) {
                    this.load_import_file(window, cx);
                }
            },
        )
        .detach();
        let handle = toml_input.read(cx).focus_handle(cx);
        window.focus(&handle, cx);
        self.lifecycle_notice = None;
        self.dialog = Some(FlowDialog::Import {
            path_input,
            toml_input,
            replace: false,
            error: None,
        });
        cx.notify();
    }

    /// Read the typed import path and put the file into the TOML field.
    fn load_import_file(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (path_input, toml_input) = match &self.dialog {
            Some(FlowDialog::Import {
                path_input,
                toml_input,
                ..
            }) => (path_input.clone(), toml_input.clone()),
            _ => return,
        };
        let typed = path_input.read(cx).value().trim().to_owned();
        if typed.is_empty() {
            self.set_dialog_error("Enter a .toml file path first, or paste TOML below.".to_owned());
            cx.notify();
            return;
        }
        let path = PathBuf::from(&typed);
        let path = if path.is_absolute() {
            path
        } else {
            self.repo_path.join(path)
        };
        match std::fs::read_to_string(&path) {
            Ok(text) => {
                toml_input.update(cx, |state, cx| state.set_value(text, window, cx));
                if let Some(FlowDialog::Import { error, .. }) = &mut self.dialog {
                    *error = None;
                }
                let handle = toml_input.read(cx).focus_handle(cx);
                window.focus(&handle, cx);
            }
            Err(error) => {
                self.set_dialog_error(format!("Could not read {}: {error}", path.display()));
            }
        }
        cx.notify();
    }

    fn begin_export_dialog(
        &mut self,
        flow: FlowRef,
        id: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.dismiss_flow_menu(cx);
        let path = flow_path(&self.repo_path, &flow);
        let (text, error) = match flows::export_flow(&self.repo_path, &flow) {
            Ok(text) => (text, None),
            Err(error) => (String::new(), Some(error.to_string())),
        };
        self.lifecycle_notice = None;
        self.dialog = Some(FlowDialog::Export {
            id,
            path,
            text,
            error,
            notice: None,
        });
        window.focus(&self.dialog_focus, cx);
        cx.notify();
    }

    fn begin_delete_dialog(
        &mut self,
        flow: FlowRef,
        id: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.dismiss_flow_menu(cx);
        let path = flow_path(&self.repo_path, &flow);
        let mut pins = Vec::new();
        let mut policies = Vec::new();
        let mut agents = Vec::new();
        let mut blocked = None;
        if id.is_empty() {
            blocked = Some(
                "This flow has no readable identity, so its pinning runs cannot be checked;                  repair or remove the file manually."
                    .to_owned(),
            );
        } else {
            match flows::pinning_runs(&self.repo_path, &id) {
                Ok(found) => pins = found,
                Err(error) => {
                    blocked = Some(format!("Could not check pinning runs: {error}"));
                }
            }
            match flows::flow_policies(&self.repo_path, &id) {
                Ok(found) => {
                    for (policy_path, policy) in found {
                        agents.push(policy.agent.clone());
                        policies.push(PolicyEntry {
                            path: policy_path,
                            agent: policy.agent,
                        });
                    }
                }
                Err(error) => {
                    if blocked.is_none() {
                        blocked = Some(format!("Could not read its agent policies: {error}"));
                    }
                }
            }
        }
        self.lifecycle_notice = None;
        self.dialog = Some(FlowDialog::Delete {
            flow,
            id,
            path,
            pins,
            policies,
            agents,
            remove_policy: false,
            remove_machine: false,
            busy: false,
            blocked,
            error: None,
        });
        window.focus(&self.dialog_focus, cx);
        cx.notify();
    }

    fn begin_debris_clean_dialog(
        &mut self,
        ids: Vec<String>,
        labels: Vec<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.dismiss_flow_menu(cx);
        self.lifecycle_notice = None;
        self.dialog = Some(FlowDialog::DebrisClean { ids, labels });
        window.focus(&self.dialog_focus, cx);
        cx.notify();
    }

    fn toggle_import_replace(&mut self, cx: &mut Context<Self>) {
        if let Some(FlowDialog::Import { replace, .. }) = &mut self.dialog {
            *replace = !*replace;
            cx.notify();
        }
    }

    fn toggle_delete_policy(&mut self, cx: &mut Context<Self>) {
        if let Some(FlowDialog::Delete {
            remove_policy,
            busy,
            ..
        }) = &mut self.dialog
            && !*busy
        {
            *remove_policy = !*remove_policy;
            cx.notify();
        }
    }

    fn toggle_delete_machine(&mut self, cx: &mut Context<Self>) {
        if let Some(FlowDialog::Delete {
            remove_machine,
            busy,
            ..
        }) = &mut self.dialog
            && !*busy
        {
            *remove_machine = !*remove_machine;
            cx.notify();
        }
    }

    /// The dialog's primary action: do the confirmed core operation, keep the
    /// dialog open with the error on refusal, and otherwise close it, report
    /// the notice and ask the parent to rescan.
    fn submit_lifecycle_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(dialog) = self.dialog.clone() else {
            return;
        };
        match dialog {
            FlowDialog::Rename { flow, input, .. } => {
                let new_id = input.read(cx).value().trim().to_owned();
                match flows::rename_flow(&self.repo_path, &flow, &new_id) {
                    Ok(renamed) => {
                        let mut notice = format!(
                            "Renamed flow `{}` to `{}`.",
                            renamed.previous_id, renamed.id
                        );
                        if let Some(policy) = &renamed.policy {
                            notice.push_str(&format!(
                                " Its agent policy `{}` was carried at revision {}.",
                                policy.agent, policy.revision
                            ));
                        }
                        self.dialog = None;
                        self.lifecycle_notice = Some(notice);
                        window.focus(&self.root_focus, cx);
                        cx.emit(RepoFlowsEvent::FlowAdded {
                            repo: self.repo_path.clone(),
                            id: renamed.id.clone(),
                            flow: renamed.source.clone(),
                            path: renamed.path.clone(),
                        });
                        cx.notify();
                    }
                    Err(error) => {
                        self.set_dialog_error(error.to_string());
                        cx.notify();
                    }
                }
            }
            FlowDialog::Duplicate { source, input, .. } => {
                let new_id = input.read(cx).value().trim().to_owned();
                match flows::duplicate_flow(&self.repo_path, &source, &new_id) {
                    Ok(copy) => {
                        let notice =
                            format!("Duplicated flow as `{}`. {}", copy.flow.id, copy.notice);
                        let created = copy.flow;
                        self.dialog = None;
                        self.lifecycle_notice = Some(notice);
                        window.focus(&self.root_focus, cx);
                        cx.emit(RepoFlowsEvent::FlowAdded {
                            repo: self.repo_path.clone(),
                            id: created.id.clone(),
                            flow: created.source.clone(),
                            path: created.path.clone(),
                        });
                        cx.notify();
                    }
                    Err(error) => {
                        self.set_dialog_error(error.to_string());
                        cx.notify();
                    }
                }
            }
            FlowDialog::Import {
                path_input,
                toml_input,
                replace,
                ..
            } => {
                let toml_text = toml_input.read(cx).value().to_string();
                let typed_path = path_input.read(cx).value().trim().to_owned();
                let text = if toml_text.trim().is_empty() {
                    if typed_path.is_empty() {
                        self.set_dialog_error(
                            "Paste flow TOML or enter a .toml file path first.".to_owned(),
                        );
                        cx.notify();
                        return;
                    }
                    let path = PathBuf::from(&typed_path);
                    let path = if path.is_absolute() {
                        path
                    } else {
                        self.repo_path.join(path)
                    };
                    match std::fs::read_to_string(&path) {
                        Ok(text) => text,
                        Err(error) => {
                            self.set_dialog_error(format!(
                                "Could not read {}: {error}",
                                path.display()
                            ));
                            cx.notify();
                            return;
                        }
                    }
                } else {
                    toml_text
                };
                match flows::import_flow(&self.repo_path, &text, replace) {
                    Ok(imported) => {
                        let notice = imported.notice.clone().unwrap_or_else(|| {
                            format!(
                                "{} flow `{}`.",
                                if imported.replaced {
                                    "Replaced"
                                } else {
                                    "Imported"
                                },
                                imported.id
                            )
                        });
                        self.dialog = None;
                        self.lifecycle_notice = Some(notice);
                        window.focus(&self.root_focus, cx);
                        cx.emit(RepoFlowsEvent::FlowAdded {
                            repo: self.repo_path.clone(),
                            id: imported.id.clone(),
                            flow: imported.source.clone(),
                            path: imported.path.clone(),
                        });
                        cx.notify();
                    }
                    Err(error) => {
                        self.set_dialog_error(error.to_string());
                        cx.notify();
                    }
                }
            }
            FlowDialog::Delete {
                flow,
                id,
                pins,
                blocked,
                remove_policy,
                remove_machine,
                busy,
                ..
            } => {
                if busy || !pins.is_empty() || blocked.is_some() || id.is_empty() {
                    return;
                }
                if let Some(FlowDialog::Delete { busy, error, .. }) = &mut self.dialog {
                    *busy = true;
                    *error = None;
                }
                let repo_path = self.repo_path.clone();
                cx.notify();
                cx.spawn(async move |this, cx| {
                    let result = cx
                        .background_executor()
                        .spawn(async move {
                            match flows::delete_flow(
                                &repo_path,
                                &flow,
                                DeleteFlowOptions { remove_policy },
                            ) {
                                Ok(deleted) => {
                                    let mut notice = deleted
                                        .notice
                                        .clone()
                                        .unwrap_or_else(|| format!("Deleted flow `{}`.", deleted.id));
                                    if remove_machine {
                                        for agent in &deleted.agents {
                                            match crate::isolation_install::uninstall_agent(agent) {
                                                Ok(()) => notice.push_str(&format!(
                                                    " Removed machine definitions for `{agent}`."
                                                )),
                                                Err(error) => notice.push_str(&format!(
                                                    " Could not remove machine definitions for `{agent}`: {error}."
                                                )),
                                            }
                                        }
                                    }
                                    Ok((deleted, notice))
                                }
                                Err(error) => Err(error.to_string()),
                            }
                        })
                        .await;
                    let _ = this.update_in(cx, |view, window, cx| {
                        // Only settle into a dialog that is still this busy
                        // delete confirmation.
                        if !matches!(
                            &view.dialog,
                            Some(FlowDialog::Delete { busy: true, .. })
                        ) {
                            return;
                        }
                        match result {
                            Ok((deleted, notice)) => {
                                view.dialog = None;
                                view.lifecycle_notice = Some(notice);
                                window.focus(&view.root_focus, cx);
                                cx.emit(RepoFlowsEvent::FlowAdded {
                                    repo: view.repo_path.clone(),
                                    id: deleted.id.clone(),
                                    flow: deleted.source.clone(),
                                    path: deleted.path.clone(),
                                });
                            }
                            Err(message) => {
                                if let Some(FlowDialog::Delete { busy, .. }) = &mut view.dialog {
                                    *busy = false;
                                }
                                view.set_dialog_error(message);
                            }
                        }
                        cx.notify();
                    });
                })
                .detach();
            }
            FlowDialog::Export { .. } => {}
            FlowDialog::DebrisClean { ids, .. } => {
                self.dialog = None;
                window.focus(&self.root_focus, cx);
                self.start_debris_clean(ids, cx);
            }
        }
    }

    /// Toggle one debris item's selection (only selectable items can change).
    fn toggle_debris_item(&mut self, id: &str, cx: &mut Context<Self>) {
        if let DebrisState::Ready {
            report,
            selected,
            busy,
            ..
        } = &mut self.debris
        {
            if *busy {
                return;
            }
            let Some(item) = report.items.iter().find(|item| item.id == id) else {
                return;
            };
            if !item.selectable {
                return;
            }
            if !selected.remove(id) {
                selected.insert(id.to_owned());
            }
            cx.notify();
        }
    }

    /// Start a read-only debris scan off the UI thread.
    fn request_debris(&mut self, cx: &mut Context<Self>) {
        let path = self.repo_path.clone();
        self.debris_gen = self.debris_gen.wrapping_add(1);
        let generation = self.debris_gen;
        self.debris = DebrisState::Loading;
        cx.notify();
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move { gc::collect(&path) })
                .await;
            let _ = this.update(cx, |view, cx| {
                if view.debris_gen != generation {
                    return;
                }
                view.debris = match result {
                    Ok(report) => {
                        let selected = report
                            .default_selection()
                            .iter()
                            .map(|item| item.id.clone())
                            .collect();
                        DebrisState::Ready {
                            report,
                            selected,
                            busy: false,
                            error: None,
                            notice: None,
                        }
                    }
                    Err(error) => DebrisState::Error {
                        message: error.to_string(),
                    },
                };
                cx.notify();
            });
        })
        .detach();
    }

    /// Clean the selected debris items off the UI thread, then rescan and
    /// report what was removed and where it was logged.
    fn start_debris_clean(&mut self, ids: Vec<String>, cx: &mut Context<Self>) {
        let path = self.repo_path.clone();
        let generation = self.debris_gen;
        let old_report = match &self.debris {
            DebrisState::Ready { report, .. } => report.clone(),
            _ => return,
        };
        let old_selected = match &self.debris {
            DebrisState::Ready { selected, .. } => selected.clone(),
            _ => BTreeSet::new(),
        };
        if let DebrisState::Ready {
            busy,
            error,
            notice,
            ..
        } = &mut self.debris
        {
            *busy = true;
            *error = None;
            *notice = None;
        }
        cx.notify();
        cx.spawn(async move |this, cx| {
            let (outcome, report) = cx
                .background_executor()
                .spawn(async move {
                    let outcome = gc::clean(&path, Some(&ids), false);
                    let report = gc::collect(&path);
                    (outcome, report)
                })
                .await;
            let _ = this.update(cx, |view, cx| {
                if view.debris_gen != generation {
                    return;
                }
                match outcome {
                    Ok(outcome) => {
                        let mut error = if outcome.failures.is_empty() {
                            None
                        } else {
                            Some(format!(
                                "Some items were not removed: {}",
                                outcome.failures.join("; ")
                            ))
                        };
                        let notice = match (&outcome.log_path, outcome.removed.len()) {
                            (Some(log), 0) => {
                                format!("Removed no items; recorded in {}", log.display())
                            }
                            (Some(log), count) => {
                                format!("Removed {count} item(s); recorded in {}", log.display())
                            }
                            (None, 0) => "Removed no items.".to_owned(),
                            (None, count) => format!("Removed {count} item(s)."),
                        };
                        let (new_report, selected) = match report {
                            Ok(report) => {
                                let selected = report
                                    .default_selection()
                                    .iter()
                                    .map(|item| item.id.clone())
                                    .collect();
                                (report, selected)
                            }
                            Err(collect_error) => {
                                if error.is_none() {
                                    error = Some(format!(
                                        "Items were removed, but the rescan failed: {collect_error}"
                                    ));
                                }
                                (old_report, BTreeSet::new())
                            }
                        };
                        view.debris = DebrisState::Ready {
                            report: new_report,
                            selected,
                            busy: false,
                            error,
                            notice: Some(notice),
                        };
                    }
                    Err(error) => {
                        view.debris = DebrisState::Ready {
                            report: old_report,
                            selected: old_selected,
                            busy: false,
                            error: Some(error.to_string()),
                            notice: None,
                        };
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    // ---- rendering --------------------------------------------------------

    /// The page header: the **Back to repositories** link, the repository name
    /// and count line, and the primary **New flow** action while the composer
    /// is closed. The parent no longer draws a head above this view.
    fn render_header(
        &self,
        title: String,
        count: Option<usize>,
        create_default: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let mut title_row = div()
            .flex()
            .items_center()
            .gap(px(10.))
            .w_full()
            .min_w_0()
            .child(
                div()
                    .id("flow-repo-flows-title")
                    .debug_selector(|| "flow-repo-flows-title".into())
                    .role(Role::Heading)
                    .aria_label(title.clone())
                    .test_support()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_size(px(theme::font_screen_title()))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(theme::text())
                    .child(title),
            );
        if create_default {
            title_row = title_row.child(create_default_button(cx));
        }
        if count.is_some() {
            title_row = title_row.child(import_flow_button(cx));
        }
        if !self.compose_open && count.is_some() {
            title_row = title_row.child(new_flow_button(cx));
        }
        let mut header = div()
            .id("flow-repo-flows-header")
            .debug_selector(|| "flow-repo-flows-header".into())
            .flex_shrink_0()
            .flex()
            .flex_col()
            .gap(px(5.))
            .px(px(theme::scaled(shell::DETAIL_PADDING)))
            .pt(px(theme::scaled(14.)))
            .pb(px(theme::scaled(12.)))
            .bg(theme::panel())
            .border_b_1()
            .border_color(theme::hairline())
            .child(back_link(cx))
            .child(title_row);
        if let Some(count) = count {
            header = header.child(meta_line(count));
        }
        header.into_any_element()
    }

    /// The landing body below the page header, in the approved order
    /// (decision D3): **Needs you** → **Open in** → **Status** → **Flows**.
    /// Every card shares the composer/cards column width so the page reads as
    /// one column.
    fn render_landing(&mut self, repo: &RepoView, cx: &mut Context<Self>) -> AnyElement {
        div()
            .flex()
            .flex_col()
            .gap(px(12.))
            .w_full()
            .max_w(px(theme::scaled(CONTENT_MAX_WIDTH)))
            .min_w_0()
            .child(self.render_needs_you(repo, cx))
            .child(self.render_open_in(repo, cx))
            .child(self.render_status())
            .child(self.render_flows(repo, cx))
            .child(self.render_debris(cx))
            .into_any_element()
    }

    /// **Needs you**: one row per run in Waiting or Blocked (the same
    /// [`crate::store::Column::is_attention`] predicate the list and the board
    /// lane read), plus the `uncommitted changes` row when the working tree is
    /// dirty. When nothing needs a person the card says so in the same shape
    /// (`Nothing needs you · N flows · clean`). A run row emits
    /// [`RepoFlowsEvent::OpenRun`]; the dirty row is informational and draws no
    /// click affordance.
    fn render_needs_you(&self, repo: &RepoView, cx: &mut Context<Self>) -> AnyElement {
        let attention: Vec<_> = repo
            .runs
            .iter()
            .filter(|run| run.column.is_attention())
            .collect();
        let clean = attention.is_empty() && !repo.dirty;
        let mut rows = div().flex().flex_col().gap(px(6.)).w_full().min_w_0();
        if clean {
            rows = rows.child(needs_you_nothing(repo.flow_count()));
        } else {
            for run in &attention {
                rows = rows.child(self.render_needs_you_run(run, cx));
            }
            if repo.dirty {
                rows = rows.child(needs_you_dirty());
            }
        }
        card("flow-repo-needs-you", "Needs you", rows.into_any_element())
    }

    /// The stable selector token of a **Needs you** run row: the run's issue
    /// folder name, slugged, with the `-2`, `-3` duplicate rule of
    /// [`card_keys`]. The predicate is the one [`Self::render_needs_you`]
    /// counts with, so a probe can name every row it draws.
    fn needs_you_selector(&self, run: &crate::store::Run) -> String {
        let siblings = self
            .snapshot
            .repo(&self.repo_path)
            .map(|repo| repo.runs.as_slice())
            .unwrap_or(&[]);
        let base = slug(&run.key.id);
        let mut ordinal = 0usize;
        for other in siblings {
            if slug(&other.key.id) != base {
                continue;
            }
            ordinal += 1;
            if other.key.id == run.key.id {
                break;
            }
        }
        if ordinal <= 1 {
            format!("flow-repo-card-needs-you-{base}")
        } else {
            format!("flow-repo-card-needs-you-{base}-{ordinal}")
        }
    }

    /// One **Needs you** row for a waiting/blocked run: `title · step · age`,
    /// a plain button that emits [`RepoFlowsEvent::OpenRun`] for that run.
    fn render_needs_you_run(&self, run: &crate::store::Run, cx: &mut Context<Self>) -> AnyElement {
        let (step, _) = run.current_step_and_task();
        let age = run
            .age()
            .or_else(|| store::age_words(run.updated))
            .unwrap_or_else(|| "now".to_owned());
        let title = run.title.clone();
        let text = format!("{title} · {step} · {age}");
        let accessible = format!("Open {title}, {step}, {age}");
        let selector = self.needs_you_selector(run);
        let id = selector.clone();
        let click_key = run.key.clone();
        let key_key = run.key.clone();
        div()
            .id(SharedString::from(id))
            .debug_selector(move || selector.clone())
            .a11y_button(accessible)
            .test_support()
            .cursor_pointer()
            .tab_index(0)
            .flex()
            .items_center()
            .gap(px(8.))
            .w_full()
            .min_w_0()
            .px(px(theme::scaled(10.)))
            .py(px(theme::scaled(7.)))
            .rounded(px(theme::scaled(2.)))
            .border_1()
            .border_color(theme::hairline())
            .bg(theme::panel())
            .hover(|style| style.bg(theme::raised()))
            .focus_visible(|style| style.border_color(theme::accent()))
            .on_click(cx.listener(move |_this, _, _, cx| {
                cx.emit(RepoFlowsEvent::OpenRun {
                    key: click_key.clone(),
                });
            }))
            .on_key_down(cx.listener(move |_this, event: &KeyDownEvent, _, cx| {
                if matches!(event.keystroke.key.as_str(), "enter" | "space" | " ") {
                    cx.emit(RepoFlowsEvent::OpenRun {
                        key: key_key.clone(),
                    });
                    cx.stop_propagation();
                }
            }))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_size(px(theme::font_sub()))
                    .text_color(theme::text())
                    .child(text),
            )
            .into_any_element()
    }

    /// **Open in**: the repository's two hand-off verbs, Station and folder.
    /// Station deep-links through the sibling app's door; the folder action
    /// writes the repository folder path to the clipboard (the same verb the
    /// row menu's `Copy folder path` offers). Nothing here starts a run or an
    /// agent.
    fn render_open_in(&self, repo: &RepoView, cx: &mut Context<Self>) -> AnyElement {
        let root = repo.root.clone().unwrap_or_else(|| repo.path.clone());
        let folder = store::display_path(&root);
        let folder_copy = folder.clone();
        let station = station_action(&root, cx);
        let folder_selector = "flow-repo-folder".to_owned();
        let folder_id = folder_selector.clone();
        let mut rows = div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap_x(px(8.))
            .gap_y(px(4.))
            .w_full()
            .min_w_0()
            .child(station)
            .child(
                div()
                    .id(SharedString::from(folder_id))
                    .debug_selector(move || folder_selector.clone())
                    .a11y_button(format!("Copy folder path: {folder}"))
                    .test_support()
                    .cursor_pointer()
                    .tab_index(0)
                    .flex()
                    .items_center()
                    .gap(px(4.))
                    .h(px(theme::scaled(24.)))
                    .px(px(theme::scaled(4.)))
                    .rounded(px(6.))
                    .text_size(px(theme::font_micro()))
                    .text_color(theme::text_muted())
                    .hover(|style| style.text_color(theme::text()))
                    .focus_visible(|style| style.bg(theme::raised()))
                    .on_click(cx.listener(move |_this, _, _, cx| {
                        cx.write_to_clipboard(gpui::ClipboardItem::new_string(folder_copy.clone()));
                        cx.notify();
                    }))
                    .child(icon(
                        "icons/icon-copy.svg",
                        px(theme::scaled(12.)),
                        theme::text_muted(),
                    ))
                    .child("Copy folder path"),
            );
        rows = rows.child(
            div()
                .font_family(theme::code_font())
                .text_size(px(theme::font_micro()))
                .text_color(theme::text_dim())
                .min_w_0()
                .max_w(px(theme::scaled(360.)))
                .truncate()
                .child(folder),
        );
        card("flow-repo-open-in", "Open in", rows.into_any_element())
    }

    /// **Status**: the existing repository facts strip, retitled from the
    /// page's first element to a reference card (D3). The wrapper keeps the
    /// `flow-repo-flows-facts` selector so the facts probes keep reading it.
    fn render_status(&self) -> AnyElement {
        card("flow-repo-status", "Status", self.render_facts())
    }

    /// The compact repository strip: the real [`crate::repo_facts`] reading,
    /// or an honest loading/idle/error row. It never performs I/O and the
    /// cards below never wait on it.
    fn render_facts(&self) -> AnyElement {
        let path_display = store::display_path(&self.repo_path);
        let state = match self.facts.state() {
            None => facts_idle(&path_display),
            Some(FactsState::Loading { path }) => facts_loading(path),
            Some(FactsState::Ready(facts)) => facts_ready(facts),
            Some(FactsState::Error { path, message }) => facts_error(path, message),
        };
        div()
            .id("flow-repo-flows-facts")
            .debug_selector(|| "flow-repo-flows-facts".into())
            .flex()
            .flex_col()
            .gap(px(6.))
            .w_full()
            .min_w_0()
            .child(state)
            .into_any_element()
    }

    /// The composer and the cards directly under the strip: no Flows heading
    /// and no separate New flow row. A discovery problem stays honest; a
    /// no-flow repository shows the quiet "No flows yet." line under the
    /// composer.
    fn render_flows(&mut self, repo: &RepoView, cx: &mut Context<Self>) -> AnyElement {
        let count = repo.flow_count();
        let mut column = div()
            .flex()
            .flex_col()
            .gap(px(12.))
            .w_full()
            .max_w(px(theme::scaled(CONTENT_MAX_WIDTH)))
            .min_w_0();
        if let Some(problem) = &repo.flows_problem {
            column = column.child(flows_problem(problem));
        }
        if let Some(notice) = &self.lifecycle_notice {
            column = column.child(lifecycle_notice_banner(notice));
        }
        if self.compose_open {
            column = column.child(
                div()
                    .debug_selector(|| "flow-repo-flows-compose".into())
                    .w_full()
                    .min_w_0()
                    .child(self.compose.clone()),
            );
        }
        if count == 0 {
            if repo.flows_problem.is_none() {
                column = column.child(flows_empty(!self.compose_open, cx));
            }
        } else {
            column = column.child(self.render_cards(repo, cx));
        }
        column.into_any_element()
    }

    /// The flow cards from the snapshot, in store order (legacy slot first,
    /// then named flows), plain buttons with no edit or save controls.
    fn render_cards(&mut self, repo: &RepoView, cx: &mut Context<Self>) -> AnyElement {
        let keys = card_keys(&repo.flows);
        let mut cards = div()
            .id("flow-repo-flows-cards")
            .debug_selector(|| "flow-repo-flows-cards".into())
            .flex()
            .flex_col()
            .gap(px(8.))
            .w_full()
            .min_w_0();
        for (flow, key) in repo.flows.iter().zip(keys.iter()) {
            let trigger = self
                .flow_triggers
                .entry(flow.path.clone())
                .or_insert_with(|| cx.focus_handle())
                .clone();
            cards = cards.child(self.render_flow_card(key, flow, trigger, cx));
        }
        cards.into_any_element()
    }

    /// One flow card in the design's shape: a head row with the flow glyph,
    /// the name, the right-aligned step/gate counts and a chevron, then the
    /// kind-coloured chip chain (or the honest problem for an invalid flow).
    /// Clicking or Enter/Space selects the card and emits `OpenFlow`; there is
    /// no edit or save affordance.
    fn render_flow_card(
        &self,
        key: &str,
        flow: &FlowView,
        trigger: FocusHandle,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let base = format!("flow-repo-card-{key}");
        let name_selector = format!("{base}-name");
        let meta_selector = format!("{base}-meta");
        let chain_selector = format!("{base}-chain");
        let problem_selector = format!("{base}-problem");
        let label = flow.label();
        let file = relative_flow_path(&flow.path);
        let valid = flow.is_valid();
        let meta = if valid {
            flow_counts_meta(flow)
        } else {
            String::new()
        };
        let problem = flow.problem.as_deref().map(one_line);
        let selected = self.selected_flow.as_deref() == Some(flow.path.as_path());
        let mut accessible = match (&problem, valid) {
            (Some(problem), _) => {
                format!("Open flow {label}, problem: {problem}, {file}")
            }
            (None, true) => format!("Open flow {label}, {meta}, {file}"),
            (None, false) => format!("Open flow {label}, unreadable, {file}"),
        };
        if selected {
            accessible.push_str(", selected");
        }
        let click_flow = flow.flow_ref();
        let click_path = flow.path.clone();
        let key_flow = flow.flow_ref();
        let key_path = flow.path.clone();
        let base_id = base.clone();
        let mut card = div()
            .id(SharedString::from(base.clone()))
            .debug_selector(move || base_id.clone())
            .a11y_button(accessible)
            .test_support()
            .cursor_pointer()
            .tab_index(0)
            .flex()
            .flex_col()
            .gap(px(8.))
            .w_full()
            .min_w_0()
            .px(px(theme::scaled(14.)))
            .py(px(theme::scaled(12.)))
            .rounded(px(theme::scaled(2.)))
            .border_1()
            .border_color(if selected {
                theme::accent()
            } else {
                theme::hairline()
            })
            .bg(theme::panel())
            .hover(|style| style.bg(theme::raised()))
            .focus_visible(|style| style.border_color(theme::accent()))
            .on_click(cx.listener(move |this, _, _, cx| {
                this.open_flow(click_flow.clone(), click_path.clone(), cx);
            }))
            .on_key_down(cx.listener(move |this, event: &KeyDownEvent, _, cx| {
                if matches!(event.keystroke.key.as_str(), "enter" | "space" | " ") {
                    this.open_flow(key_flow.clone(), key_path.clone(), cx);
                    cx.stop_propagation();
                }
            }));
        let mut head = div()
            .flex()
            .items_center()
            .gap(px(8.))
            .w_full()
            .min_w_0()
            .child(icon(
                "icons/icon-flow.svg",
                px(theme::icon_small()),
                if valid {
                    theme::accent_ink()
                } else {
                    theme::DANGER
                },
            ))
            .child(
                div()
                    .id(SharedString::from(name_selector.clone()))
                    .debug_selector({
                        let name_selector = name_selector.clone();
                        move || name_selector.clone()
                    })
                    .role(Role::Heading)
                    .aria_label(label.clone())
                    .test_support()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_size(px(theme::font_name()))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(theme::text())
                    .child(label.clone()),
            );
        if valid {
            head = head.child(
                div()
                    .id(SharedString::from(meta_selector.clone()))
                    .debug_selector({
                        let meta_selector = meta_selector.clone();
                        move || meta_selector.clone()
                    })
                    .role(Role::Group)
                    .aria_label(meta.clone())
                    .test_support()
                    .flex_shrink_0()
                    .whitespace_nowrap()
                    .text_size(px(theme::font_micro()))
                    .text_color(theme::text_muted())
                    .child(meta.clone()),
            );
        }
        if let Some(flow_ref) = flow.flow_ref() {
            let actions_selector = format!("{base}-actions");
            let actions_id = actions_selector.clone();
            let actions_aria = format!("Flow actions for {label}");
            let open = self
                .flow_menu
                .as_ref()
                .is_some_and(|menu| menu.path == flow.path);
            let click_flow = Some(flow_ref.clone());
            let key_flow = Some(flow_ref);
            let click_path = flow.path.clone();
            let key_path = flow.path.clone();
            let click_id = flow.id.clone();
            let key_id = flow.id.clone();
            let bounds_map = Rc::clone(&self.trigger_bounds);
            let bounds_path = flow.path.clone();
            head = head.child(
                div()
                    .id(SharedString::from(actions_id))
                    .debug_selector(move || actions_selector.clone())
                    .a11y_button(actions_aria)
                    .aria_expanded(open)
                    .test_support()
                    .cursor_pointer()
                    .tab_index(0)
                    .track_focus(&trigger)
                    .flex()
                    .items_center()
                    .justify_center()
                    .size(px(theme::scaled(24.)))
                    .rounded(px(6.))
                    .hover(|style| style.bg(theme::raised()))
                    .focus_visible(|style| style.bg(theme::raised()))
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_prepaint(move |bounds, _, _| {
                        bounds_map.borrow_mut().insert(bounds_path.clone(), bounds);
                    })
                    .on_click(cx.listener(move |this, _, window, cx| {
                        cx.stop_propagation();
                        if let Some(flow) = click_flow.clone() {
                            this.open_flow_menu(
                                click_path.clone(),
                                flow,
                                click_id.clone(),
                                window,
                                cx,
                            );
                        }
                    }))
                    .on_key_down(cx.listener(move |this, event: &KeyDownEvent, window, cx| {
                        let is_open = this
                            .flow_menu
                            .as_ref()
                            .is_some_and(|menu| menu.path == key_path);
                        match event.keystroke.key.as_str() {
                            "enter" | "space" | " " => {
                                cx.stop_propagation();
                                if is_open {
                                    this.close_flow_menu(window, cx);
                                } else if let Some(flow) = key_flow.clone() {
                                    this.open_flow_menu(
                                        key_path.clone(),
                                        flow,
                                        key_id.clone(),
                                        window,
                                        cx,
                                    );
                                }
                            }
                            "escape" if is_open => {
                                cx.stop_propagation();
                                this.close_flow_menu(window, cx);
                            }
                            "down" | "up" => {
                                cx.stop_propagation();
                                let key = event.keystroke.key.as_str();
                                if is_open {
                                    this.focus_menu_row(
                                        if key == "down" { 0 } else { 4 },
                                        window,
                                        cx,
                                    );
                                } else if let Some(flow) = key_flow.clone() {
                                    this.open_flow_menu(
                                        key_path.clone(),
                                        flow,
                                        key_id.clone(),
                                        window,
                                        cx,
                                    );
                                    this.focus_menu_row(
                                        if key == "down" { 0 } else { 4 },
                                        window,
                                        cx,
                                    );
                                }
                            }
                            _ => {}
                        }
                    }))
                    .child(icon(
                        "icons/icon-more.svg",
                        px(theme::scaled(16.)),
                        theme::text_dim(),
                    )),
            );
        }
        head = head.child(icon(
            "icons/icon-chevron-right.svg",
            px(theme::scaled(14.)),
            theme::text_muted(),
        ));
        card = card.child(head);
        if valid {
            if let Some(graph) = flow.graph.as_ref() {
                card = card.child(render_chain(chain_selector, graph));
            }
        } else {
            let problem_text =
                problem.unwrap_or_else(|| "the flow has no readable graph".to_owned());
            let problem_id = problem_selector.clone();
            card = card.child(
                div()
                    .id(SharedString::from(problem_selector))
                    .debug_selector(move || problem_id.clone())
                    .role(Role::Alert)
                    .aria_label(format!("Problem: {problem_text}"))
                    .test_support()
                    .whitespace_normal()
                    .text_size(px(theme::font_sub()))
                    .line_height(relative(1.45))
                    .text_color(theme::DANGER)
                    .child(problem_text),
            );
        }
        card.into_any_element()
    }

    /// The selected debris items and exact confirmation labels, in report
    /// order. `None` while busy, not ready, or with nothing selected.
    fn debris_clean_request(&self) -> Option<(Vec<String>, Vec<String>)> {
        let DebrisState::Ready {
            report,
            selected,
            busy,
            ..
        } = &self.debris
        else {
            return None;
        };
        if *busy {
            return None;
        }
        let items: Vec<&gc::GcItem> = report
            .items
            .iter()
            .filter(|item| item.selectable && selected.contains(&item.id))
            .collect();
        if items.is_empty() {
            return None;
        }
        let ids = items.iter().map(|item| item.id.clone()).collect();
        let labels = items
            .iter()
            .map(|item| format!("{} — {}", item.describe(), item.reason))
            .collect();
        Some((ids, labels))
    }

    /// The card overflow menu: five actions, each a focus stop with Enter,
    /// Space, arrow navigation and Esc returning to the trigger.
    fn render_flow_menu(&mut self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let menu = self.flow_menu.clone()?;
        let flow = menu.flow.clone()?;
        let id = menu.id.clone().unwrap_or_default();
        let rows = self.flow_menu_rows.clone();
        let [r0, r1, r2, r3, r4, ..] = rows.as_slice() else {
            return None;
        };
        let anchor_bounds = self.trigger_bounds.borrow().get(&menu.path).copied();
        let anchor = Rc::new(RefCell::new(anchor_bounds));
        let mut card = controls::popover_card()
            .id("flow-repo-card-menu")
            .debug_selector(|| "flow-repo-card-menu".into())
            .role(Role::Menu)
            .aria_label(format!("Flow actions for {id}"))
            .min_w(px(theme::scaled(200.)))
            .occlude()
            .flex()
            .flex_col()
            .gap(px(2.))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_mouse_down_out(
                cx.listener(move |this, event: &gpui::MouseDownEvent, _, cx| {
                    if let Some(bounds) = *anchor.borrow()
                        && bounds.contains(&event.position)
                    {
                        return;
                    }
                    this.dismiss_flow_menu(cx);
                }),
            );
        let f = flow.clone();
        let i = id.clone();
        card = card.child(flow_menu_row(
            "flow-repo-card-menu-rename",
            "Rename flow",
            "icons/icon-file.svg",
            false,
            (0, r0.clone()),
            cx,
            move |this, window, cx| this.begin_rename_dialog(f.clone(), i.clone(), window, cx),
        ));
        let f = flow.clone();
        let i = id.clone();
        card = card.child(flow_menu_row(
            "flow-repo-card-menu-duplicate",
            "Duplicate flow",
            "icons/icon-copy.svg",
            false,
            (1, r1.clone()),
            cx,
            move |this, window, cx| this.begin_duplicate_dialog(f.clone(), i.clone(), window, cx),
        ));
        let f = flow.clone();
        let i = id.clone();
        card = card.child(flow_menu_row(
            "flow-repo-card-menu-export",
            "Export flow",
            "icons/icon-code.svg",
            false,
            (2, r2.clone()),
            cx,
            move |this, window, cx| this.begin_export_dialog(f.clone(), i.clone(), window, cx),
        ));
        card = card.child(flow_menu_row(
            "flow-repo-card-menu-import",
            "Import flow",
            "icons/icon-plus.svg",
            false,
            (3, r3.clone()),
            cx,
            move |this, window, cx| this.begin_import_dialog(window, cx),
        ));
        let f = flow.clone();
        let i = id.clone();
        card = card.child(flow_menu_row(
            "flow-repo-card-menu-delete",
            "Delete flow",
            "icons/icon-trash.svg",
            true,
            (4, r4.clone()),
            cx,
            move |this, window, cx| this.begin_delete_dialog(f.clone(), i.clone(), window, cx),
        ));
        Some(
            deferred(
                anchored()
                    .anchor(Anchor::TopRight)
                    .position(menu.at)
                    .snap_to_window_with_margin(px(theme::scaled(8.)))
                    .child(card),
            )
            .with_priority(1)
            .into_any_element(),
        )
    }

    /// The one lifecycle modal: inline validation errors, explicit confirms,
    /// keyboard-operable actions and Esc/Cancel closing back to the root.
    fn render_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Option<AnyElement> {
        let dialog = self.dialog.clone()?;
        let escape = cx.listener(|this, event: &KeyDownEvent, window, cx| {
            if event.keystroke.key == "escape" {
                cx.stop_propagation();
                this.close_dialog(window, cx);
            }
        });
        let close_x = cx.listener(|this, _, window, cx| {
            cx.stop_propagation();
            this.close_dialog(window, cx);
        });
        let close_scrim = cx.listener(|this, _, window, cx| {
            cx.stop_propagation();
            this.close_dialog(window, cx);
        });

        let (title, width, body, footer): (String, f32, AnyElement, AnyElement) = match dialog {
            FlowDialog::Rename {
                old_id,
                input,
                error,
                ..
            } => {
                let title = "Rename flow".to_owned();
                let mut body = dialog_body();
                body = body.child(lifecycle_text(format!(
                    "Rename `{old_id}`. A named flow moves to its new `.flow/<id>.toml` file and \
                     the legacy slot stays in place. The revision bumps, and the flow's agent \
                     policy (if it has one) follows with its revision bumped. Existing run pins \
                     keep their own immutable copy."
                )));
                body = body.child(
                    field::mono("flow-repo-rename-input", &input, window, cx)
                        .aria_label("New flow id")
                        .test_support(),
                );
                if let Some(error) = error {
                    body = body.child(lifecycle_error(&error));
                }
                let footer = shell::dialog_footer(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(8.))
                        .child(lifecycle_button(
                            "flow-repo-rename-cancel",
                            "Cancel",
                            LifecycleButtonKind::Quiet,
                            true,
                            cx,
                            |this, window, cx| this.close_dialog(window, cx),
                        ))
                        .child(lifecycle_button(
                            "flow-repo-rename-submit",
                            "Rename flow",
                            LifecycleButtonKind::Primary,
                            true,
                            cx,
                            |this, window, cx| this.submit_lifecycle_dialog(window, cx),
                        )),
                );
                (
                    title,
                    theme::scaled(540.),
                    body.into_any_element(),
                    footer.into_any_element(),
                )
            }
            FlowDialog::Duplicate {
                old_id,
                input,
                error,
                ..
            } => {
                let title = "Duplicate flow".to_owned();
                let mut body = dialog_body();
                body = body.child(lifecycle_text(format!(
                    "Duplicate `{old_id}` as a new named flow. The source's agent policy is not \
                     copied or re-pointed: when the copied graph has harness steps, a fresh \
                     policy is proposed for the new flow with its own agent id."
                )));
                body = body.child(
                    field::mono("flow-repo-duplicate-input", &input, window, cx)
                        .aria_label("New flow id")
                        .test_support(),
                );
                if let Some(error) = error {
                    body = body.child(lifecycle_error(&error));
                }
                let footer = shell::dialog_footer(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(8.))
                        .child(lifecycle_button(
                            "flow-repo-duplicate-cancel",
                            "Cancel",
                            LifecycleButtonKind::Quiet,
                            true,
                            cx,
                            |this, window, cx| this.close_dialog(window, cx),
                        ))
                        .child(lifecycle_button(
                            "flow-repo-duplicate-submit",
                            "Duplicate flow",
                            LifecycleButtonKind::Primary,
                            true,
                            cx,
                            |this, window, cx| this.submit_lifecycle_dialog(window, cx),
                        )),
                );
                (
                    title,
                    theme::scaled(540.),
                    body.into_any_element(),
                    footer.into_any_element(),
                )
            }
            FlowDialog::Import {
                path_input,
                toml_input,
                replace,
                error,
            } => {
                let title = "Import flow".to_owned();
                let mut body = dialog_body();
                body = body.child(lifecycle_text(
                    "Paste flow TOML or load a .toml file. The flow id is the TOML `name`, which \
                     must be a valid lowercase id; a new import writes `.flow/<id>.toml` at \
                     revision 1 and never overwrites an existing flow unless Replace is checked.",
                ));
                body = body.child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(8.))
                        .w_full()
                        .min_w_0()
                        .child(
                            div().flex_1().min_w_0().child(
                                field::mono("flow-repo-import-path", &path_input, window, cx)
                                    .aria_label("Path to a .toml file")
                                    .test_support(),
                            ),
                        )
                        .child(lifecycle_button(
                            "flow-repo-import-load",
                            "Load file",
                            LifecycleButtonKind::Quiet,
                            true,
                            cx,
                            |this, window, cx| this.load_import_file(window, cx),
                        )),
                );
                let focus = toml_input.read(cx).focus_handle(cx);
                body = body.child(
                    field::boxed(
                        "flow-repo-import-toml",
                        &focus,
                        window,
                        px(theme::scaled(220.)),
                    )
                    .test_support()
                    .aria_label("Flow TOML")
                    .flex_col()
                    .items_start()
                    .min_h(px(0.))
                    .pt(px(theme::scaled(9.)))
                    .pb(px(theme::scaled(9.)))
                    .px(px(theme::scaled(6.)))
                    .child(field::bare_area(&toml_input).h_full()),
                );
                body = body.child(toggle_row(
                    "flow-repo-import-replace",
                    replace,
                    "Replace an existing flow with the same id",
                    cx,
                    |this, cx| this.toggle_import_replace(cx),
                ));
                if let Some(error) = error {
                    body = body.child(lifecycle_error(&error));
                }
                let footer = shell::dialog_footer(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(8.))
                        .child(lifecycle_button(
                            "flow-repo-import-cancel",
                            "Cancel",
                            LifecycleButtonKind::Quiet,
                            true,
                            cx,
                            |this, window, cx| this.close_dialog(window, cx),
                        ))
                        .child(lifecycle_button(
                            "flow-repo-import-submit",
                            "Import flow",
                            LifecycleButtonKind::Primary,
                            true,
                            cx,
                            |this, window, cx| this.submit_lifecycle_dialog(window, cx),
                        )),
                );
                (
                    title,
                    theme::scaled(660.),
                    body.into_any_element(),
                    footer.into_any_element(),
                )
            }
            FlowDialog::Export {
                id,
                path,
                text,
                error,
                notice,
            } => {
                let title = format!("Export `{id}`");
                let mut body = dialog_body();
                body = body.child(lifecycle_text(format!(
                    "Raw current TOML bytes from {}. The file is shown and copied as it is on \
                     disk, never re-serialized; nothing is changed.",
                    path.display()
                )));
                if let Some(error) = error.as_deref() {
                    body = body.child(lifecycle_error(error));
                }
                let mut text_box = div()
                    .id("flow-repo-export-text")
                    .debug_selector(|| "flow-repo-export-text".into())
                    .role(Role::Group)
                    .aria_label(text.clone())
                    .test_support()
                    .flex()
                    .flex_col()
                    .gap(px(1.))
                    .w_full()
                    .max_h(px(theme::scaled(320.)))
                    .overflow_y_scroll()
                    .rounded(px(6.))
                    .border_1()
                    .border_color(theme::hairline())
                    .bg(theme::well())
                    .p(px(theme::scaled(10.)))
                    .font_family(theme::code_font())
                    .text_size(px(theme::font_micro()))
                    .text_color(theme::text_dim());
                if text.is_empty() {
                    text_box = text_box.child(div().child("(the flow file is empty)"));
                } else {
                    for line in text.lines() {
                        let line = if line.is_empty() {
                            " ".to_owned()
                        } else {
                            line.to_owned()
                        };
                        text_box = text_box.child(div().whitespace_nowrap().child(line));
                    }
                }
                body = body.child(text_box);
                if let Some(notice) = notice {
                    body = body.child(lifecycle_status("flow-repo-export-notice", &notice));
                }
                let copy_text = text.clone();
                let footer = shell::dialog_footer(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(8.))
                        .child(lifecycle_button(
                            "flow-repo-export-copy",
                            "Copy TOML",
                            LifecycleButtonKind::Primary,
                            error.is_none(),
                            cx,
                            move |this, _window, cx| {
                                cx.write_to_clipboard(ClipboardItem::new_string(copy_text.clone()));
                                if let Some(FlowDialog::Export { notice, .. }) = &mut this.dialog {
                                    *notice =
                                        Some("Copied the raw TOML to the clipboard.".to_owned());
                                }
                                cx.notify();
                            },
                        ))
                        .child(lifecycle_button(
                            "flow-repo-export-close",
                            "Close",
                            LifecycleButtonKind::Quiet,
                            true,
                            cx,
                            |this, window, cx| this.close_dialog(window, cx),
                        )),
                );
                (
                    title,
                    theme::scaled(720.),
                    body.into_any_element(),
                    footer.into_any_element(),
                )
            }
            FlowDialog::Delete {
                id,
                path,
                pins,
                policies,
                agents,
                remove_policy,
                remove_machine,
                blocked,
                error,
                busy,
                ..
            } => {
                let title = format!("Delete flow `{id}`");
                let mut body = dialog_body();
                body = body.child(lifecycle_text(format!(
                    "Delete flow `{id}`? This removes {} and cannot be undone. A flow that any \
                     run pins cannot be deleted: pinned runs keep their own immutable copy and \
                     are checked before anything is removed.",
                    path.display()
                )));
                if let Some(blocked) = blocked.as_deref() {
                    body = body.child(lifecycle_alert("flow-repo-delete-blocked", blocked));
                }
                if !pins.is_empty() {
                    let names: Vec<String> = pins.iter().map(PinnedRun::label).collect();
                    body = body.child(lifecycle_alert(
                        "flow-repo-delete-pins",
                        &format!(
                            "Cannot delete: {} run(s) pin this flow: {}. Delete or move those \
                             runs' records first.",
                            pins.len(),
                            names.join(", ")
                        ),
                    ));
                }
                if policies.is_empty() {
                    body = body.child(lifecycle_text(
                        "This flow has no agent policy in `.flow/agents/`.",
                    ));
                } else {
                    let listed = policies
                        .iter()
                        .map(|policy| {
                            format!("{} (agent `{}`)", policy.path.display(), policy.agent)
                        })
                        .collect::<Vec<_>>()
                        .join(", ");
                    body = body.child(lifecycle_text(format!("Its agent policy: {listed}.")));
                    body = body.child(toggle_row(
                        "flow-repo-delete-remove-policy",
                        remove_policy,
                        "Also remove its agent policy from .flow/agents/",
                        cx,
                        |this, cx| this.toggle_delete_policy(cx),
                    ));
                }
                if !agents.is_empty() {
                    let listed = agents
                        .iter()
                        .map(|agent| format!("`{agent}`"))
                        .collect::<Vec<_>>()
                        .join(", ");
                    body = body.child(lifecycle_text(format!(
                        "Machine agent definitions for {listed} may be installed on this \
                         machine. Leaving them unchecked keeps them as a reported orphan; \
                         Settings → Agents lists them for later removal."
                    )));
                    body = body.child(toggle_row(
                        "flow-repo-delete-remove-machine",
                        remove_machine,
                        "Also uninstall machine agent definitions for this flow",
                        cx,
                        |this, cx| this.toggle_delete_machine(cx),
                    ));
                }
                if let Some(error) = error {
                    body = body.child(lifecycle_error(&error));
                }
                let enabled = pins.is_empty() && blocked.is_none() && !id.is_empty() && !busy;
                let footer = shell::dialog_footer(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(8.))
                        .child(lifecycle_button(
                            "flow-repo-delete-cancel",
                            "Cancel",
                            LifecycleButtonKind::Quiet,
                            !busy,
                            cx,
                            |this, window, cx| this.close_dialog(window, cx),
                        ))
                        .child(lifecycle_button(
                            "flow-repo-delete-confirm",
                            "Delete flow",
                            LifecycleButtonKind::Danger,
                            enabled,
                            cx,
                            |this, window, cx| this.submit_lifecycle_dialog(window, cx),
                        )),
                );
                (
                    title,
                    theme::scaled(600.),
                    body.into_any_element(),
                    footer.into_any_element(),
                )
            }
            FlowDialog::DebrisClean { labels, .. } => {
                let title = "Clean up debris?".to_owned();
                let mut body = dialog_body();
                body = body.child(lifecycle_text(format!(
                    "The following {} item(s) will be removed from {}:",
                    labels.len(),
                    self.repo_path.display()
                )));
                let joined = labels.join("\n");
                let mut list = div()
                    .id("flow-repo-debris-confirm-list")
                    .debug_selector(|| "flow-repo-debris-confirm-list".into())
                    .role(Role::Group)
                    .aria_label(joined.clone())
                    .test_support()
                    .flex()
                    .flex_col()
                    .gap(px(4.))
                    .w_full()
                    .min_w_0()
                    .max_h(px(theme::scaled(280.)))
                    .overflow_y_scroll()
                    .rounded(px(6.))
                    .border_1()
                    .border_color(theme::hairline())
                    .bg(theme::well())
                    .p(px(theme::scaled(10.)));
                for label in &labels {
                    list = list.child(lifecycle_text(format!("• {label}")));
                }
                body = body.child(list);
                body = body.child(lifecycle_text(format!(
                    "Worktrees are removed with --force, recorded task branches are deleted with \
                     git branch -D, stale git worktree entries are pruned, and selected gate \
                     cache files are removed. Nothing is force-pushed, and no other branch, the \
                     main checkout or a user file is touched. The removal is recorded in {}.",
                    gc::log_path(&self.repo_path).display()
                )));
                let footer = shell::dialog_footer(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(8.))
                        .child(lifecycle_button(
                            "flow-repo-debris-confirm-cancel",
                            "Cancel",
                            LifecycleButtonKind::Quiet,
                            true,
                            cx,
                            |this, window, cx| this.close_dialog(window, cx),
                        ))
                        .child(lifecycle_button(
                            "flow-repo-debris-confirm-clean",
                            "Clean up",
                            LifecycleButtonKind::Danger,
                            true,
                            cx,
                            |this, window, cx| this.submit_lifecycle_dialog(window, cx),
                        )),
                );
                (
                    title,
                    theme::scaled(640.),
                    body.into_any_element(),
                    footer.into_any_element(),
                )
            }
        };

        let title_el = div()
            .id("flow-repo-lifecycle-title")
            .debug_selector(|| "flow-repo-lifecycle-title".into())
            .role(Role::Heading)
            .aria_label(title.clone())
            .test_support()
            .text_size(px(theme::font_brand()))
            .font_weight(FontWeight::SEMIBOLD)
            .text_color(theme::text())
            .child(title.clone());
        let header = shell::dialog_header_element(
            title_el,
            controls::quiet_close("flow-repo-lifecycle-x", "Close the dialog")
                .debug_selector(|| "flow-repo-lifecycle-x".into())
                .on_click(close_x),
        );
        Some(
            shell::dialog_scrim()
                .id("flow-repo-lifecycle-modal")
                .debug_selector(|| "flow-repo-lifecycle-modal".into())
                .role(Role::Dialog)
                .aria_label(title)
                .test_support()
                .on_key_down(escape)
                .on_click(close_scrim)
                .child(
                    shell::dialog_card()
                        .id("flow-repo-lifecycle-card")
                        .debug_selector(|| "flow-repo-lifecycle-card".into())
                        .track_focus(&self.dialog_focus)
                        .occlude()
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .on_click(|_, _, cx| cx.stop_propagation())
                        .w(px(width))
                        .max_w(relative(1.))
                        .max_h(relative(0.92))
                        .child(header)
                        .child(body)
                        .child(footer),
                )
                .into_any_element(),
        )
    }

    /// The compact debris card: an honest empty/loading/error state, every
    /// found item with its merged/unmerged state and safety reason, a
    /// checkbox-like selection for explicit per-item selection, and a
    /// confirmed clean that names the exact items before anything is removed.
    fn render_debris(&self, cx: &mut Context<Self>) -> AnyElement {
        let mut body = div().flex().flex_col().gap(px(8.)).w_full().min_w_0();
        match &self.debris {
            DebrisState::Idle => {
                body = body.child(lifecycle_text(
                    "Check for engine-owned debris left by abandoned, held or failed runs. The \
                     scan is read-only.",
                ));
                body = body.child(lifecycle_button(
                    "flow-repo-debris-scan",
                    "Scan debris",
                    LifecycleButtonKind::Quiet,
                    true,
                    cx,
                    |this, _window, cx| this.request_debris(cx),
                ));
            }
            DebrisState::Loading => {
                body = body.child(
                    div()
                        .id("flow-repo-debris-loading")
                        .debug_selector(|| "flow-repo-debris-loading".into())
                        .role(Role::Status)
                        .aria_label("Scanning for engine-owned debris.")
                        .test_support()
                        .text_size(px(theme::font_sub()))
                        .text_color(theme::text_muted())
                        .child("Scanning for engine-owned debris…"),
                );
            }
            DebrisState::Error { message } => {
                body = body.child(lifecycle_alert(
                    "flow-repo-debris-error",
                    &format!("Debris could not be read: {message}"),
                ));
                body = body.child(lifecycle_button(
                    "flow-repo-debris-rescan",
                    "Rescan debris",
                    LifecycleButtonKind::Quiet,
                    true,
                    cx,
                    |this, _window, cx| this.request_debris(cx),
                ));
            }
            DebrisState::Ready {
                report,
                selected,
                busy,
                error,
                notice,
                ..
            } => {
                if report.items.is_empty() {
                    body = body.child(
                        div()
                            .id("flow-repo-debris-empty")
                            .debug_selector(|| "flow-repo-debris-empty".into())
                            .role(Role::Status)
                            .aria_label("No engine-owned debris found.")
                            .test_support()
                            .text_size(px(theme::font_sub()))
                            .text_color(theme::text_muted())
                            .child("No engine-owned debris found."),
                    );
                } else {
                    let summary = format!(
                        "{} item(s) · {} selected · dry run until you confirm",
                        report.items.len(),
                        selected.len()
                    );
                    body = body.child(
                        div()
                            .id("flow-repo-debris-summary")
                            .debug_selector(|| "flow-repo-debris-summary".into())
                            .role(Role::Status)
                            .aria_label(summary.clone())
                            .test_support()
                            .text_size(px(theme::font_micro()))
                            .text_color(theme::text_muted())
                            .child(summary),
                    );
                    let mut rows = div().flex().flex_col().gap(px(6.)).w_full().min_w_0();
                    for item in &report.items {
                        let item_id = item.id.clone();
                        let selectable = item.selectable && !*busy;
                        let is_selected = selected.contains(&item.id);
                        let selector = format!("flow-repo-debris-item-{}", slug(&item.id));
                        let selector_id = selector.clone();
                        let accessible = debris_item_accessible(item, is_selected);
                        let marker = if !item.selectable {
                            "– "
                        } else if is_selected {
                            "[x] "
                        } else {
                            "[ ] "
                        };
                        let mut row = div()
                            .id(SharedString::from(selector))
                            .debug_selector(move || selector_id.clone())
                            .test_support()
                            .w_full()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .gap(px(3.))
                            .px(px(theme::scaled(10.)))
                            .py(px(theme::scaled(8.)))
                            .rounded(px(6.))
                            .border_1()
                            .border_color(theme::hairline())
                            .bg(theme::well());
                        if selectable {
                            row = row
                                .cursor_pointer()
                                .tab_index(0)
                                .a11y_toggle(accessible, is_selected)
                                .focus_visible(|style| style.border_color(theme::accent()))
                                .hover(|style| style.bg(theme::raised()))
                                .on_click(cx.listener({
                                    let item_id = item_id.clone();
                                    move |this, _, _, cx| {
                                        cx.stop_propagation();
                                        this.toggle_debris_item(&item_id, cx);
                                    }
                                }))
                                .on_key_down(cx.listener({
                                    let item_id = item_id.clone();
                                    move |this, event: &KeyDownEvent, _, cx| {
                                        if matches!(
                                            event.keystroke.key.as_str(),
                                            "enter" | "space" | " "
                                        ) {
                                            cx.stop_propagation();
                                            this.toggle_debris_item(&item_id, cx);
                                        }
                                    }
                                }));
                        } else {
                            row = row.role(Role::Status).aria_label(accessible).opacity(0.65);
                        }
                        let mut top = div()
                            .flex()
                            .items_center()
                            .gap(px(6.))
                            .flex_wrap()
                            .min_w_0()
                            .child(
                                div()
                                    .font_family(theme::code_font())
                                    .text_size(px(theme::font_micro()))
                                    .text_color(theme::text_muted())
                                    .child(marker),
                            )
                            .child(
                                div()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_size(px(theme::font_sub()))
                                    .text_color(theme::text())
                                    .child(item.kind.label()),
                            )
                            .child(
                                div()
                                    .text_size(px(theme::font_micro()))
                                    .text_color(theme::text_dim())
                                    .child(debris_scope(item)),
                            );
                        if let Some(merged) = item.merged {
                            top = top.child(
                                div()
                                    .text_size(px(theme::font_micro()))
                                    .text_color(if merged { theme::OK } else { theme::CHANGES })
                                    .child(if merged { "merged" } else { "unmerged" }),
                            );
                        }
                        row = row.child(top);
                        if let Some(branch) = &item.branch {
                            row = row.child(
                                div()
                                    .font_family(theme::code_font())
                                    .text_size(px(theme::font_micro()))
                                    .text_color(theme::text_dim())
                                    .min_w_0()
                                    .truncate()
                                    .child(format!("branch {branch}")),
                            );
                        }
                        if let Some(path) = &item.path {
                            row = row.child(
                                div()
                                    .font_family(theme::code_font())
                                    .text_size(px(theme::font_micro()))
                                    .text_color(theme::text_dim())
                                    .min_w_0()
                                    .truncate()
                                    .child(path.display().to_string()),
                            );
                        }
                        row = row.child(
                            div()
                                .text_size(px(theme::font_micro()))
                                .line_height(relative(1.45))
                                .text_color(theme::text_muted())
                                .whitespace_normal()
                                .child(item.reason.clone()),
                        );
                        rows = rows.child(row);
                    }
                    body = body.child(rows);
                }
                let mut controls = div()
                    .flex()
                    .items_center()
                    .flex_wrap()
                    .gap(px(8.))
                    .w_full()
                    .min_w_0()
                    .child(lifecycle_button(
                        "flow-repo-debris-rescan",
                        "Rescan debris",
                        LifecycleButtonKind::Quiet,
                        !*busy,
                        cx,
                        |this, _window, cx| this.request_debris(cx),
                    ));
                if !report.items.is_empty() {
                    let can_clean = !*busy && !selected.is_empty();
                    controls = controls.child(lifecycle_button(
                        "flow-repo-debris-clean",
                        "Clean up selected…",
                        LifecycleButtonKind::Primary,
                        can_clean,
                        cx,
                        |this, window, cx| {
                            if let Some((ids, labels)) = this.debris_clean_request() {
                                this.begin_debris_clean_dialog(ids, labels, window, cx);
                            }
                        },
                    ));
                }
                if !*busy && selected.is_empty() && !report.items.is_empty() {
                    controls = controls.child(
                        div()
                            .id("flow-repo-debris-select-hint")
                            .debug_selector(|| "flow-repo-debris-select-hint".into())
                            .role(Role::Status)
                            .aria_label("Select at least one item to clean up.")
                            .test_support()
                            .text_size(px(theme::font_micro()))
                            .text_color(theme::text_muted())
                            .child("Select at least one item to clean up."),
                    );
                }
                if *busy {
                    controls = controls.child(
                        div()
                            .id("flow-repo-debris-busy")
                            .debug_selector(|| "flow-repo-debris-busy".into())
                            .role(Role::Status)
                            .aria_label("Cleaning selected debris.")
                            .test_support()
                            .text_size(px(theme::font_sub()))
                            .text_color(theme::text_muted())
                            .child("Cleaning selected debris…"),
                    );
                }
                body = body.child(controls);
                if let Some(error) = error {
                    body = body.child(lifecycle_alert("flow-repo-debris-error", error));
                }
                if let Some(notice) = notice {
                    body = body.child(lifecycle_status("flow-repo-debris-notice", notice));
                }
                if !report.notes.is_empty() {
                    let mut notes = div()
                        .id("flow-repo-debris-notes")
                        .debug_selector(|| "flow-repo-debris-notes".into())
                        .flex()
                        .flex_col()
                        .gap(px(2.))
                        .w_full()
                        .min_w_0();
                    for note in &report.notes {
                        notes = notes.child(
                            div()
                                .text_size(px(theme::font_micro()))
                                .text_color(theme::text_muted())
                                .whitespace_normal()
                                .child(format!("Note: {note}")),
                        );
                    }
                    body = body.child(notes);
                }
            }
        }
        card("flow-repo-debris", "Debris", body.into_any_element())
    }
}

impl EventEmitter<RepoFlowsEvent> for RepoFlowsView {}

/// A lifecycle button/menu action callback: the view, its window and context.
type FlowAction = Rc<dyn Fn(&mut RepoFlowsView, &mut Window, &mut Context<RepoFlowsView>)>;

/// A checkbox/toggle callback: the view and its context.
type FlowToggle = Rc<dyn Fn(&mut RepoFlowsView, &mut Context<RepoFlowsView>)>;

/// Which visual weight a lifecycle dialog button carries.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum LifecycleButtonKind {
    Quiet,
    Primary,
    Danger,
}

/// A dialog's body column: a padded, scrollable column of rows.
fn dialog_body() -> gpui::Stateful<gpui::Div> {
    div()
        .id("flow-repo-lifecycle-body")
        .debug_selector(|| "flow-repo-lifecycle-body".into())
        .flex()
        .flex_col()
        .gap(px(theme::scaled(12.)))
        .w_full()
        .min_w_0()
        .min_h_0()
        .overflow_y_scroll()
        .px(px(theme::scaled(16.)))
        .py(px(theme::scaled(14.)))
}

fn lifecycle_text(text: impl Into<SharedString>) -> AnyElement {
    div()
        .text_size(px(theme::font_sub()))
        .line_height(relative(1.45))
        .text_color(theme::text_muted())
        .whitespace_normal()
        .child(text.into())
        .into_any_element()
}

fn lifecycle_error(message: &str) -> AnyElement {
    div()
        .id("flow-repo-lifecycle-error")
        .debug_selector(|| "flow-repo-lifecycle-error".into())
        .role(Role::Alert)
        .aria_label(message.to_owned())
        .test_support()
        .w_full()
        .min_w_0()
        .px(px(theme::scaled(10.)))
        .py(px(theme::scaled(8.)))
        .rounded(px(6.))
        .border_1()
        .border_color(theme::DANGER)
        .bg(theme::well())
        .text_size(px(theme::font_sub()))
        .line_height(relative(1.45))
        .text_color(theme::DANGER)
        .whitespace_normal()
        .child(message.to_owned())
        .into_any_element()
}

fn lifecycle_status(selector: &'static str, message: &str) -> AnyElement {
    div()
        .id(selector)
        .debug_selector(move || selector.into())
        .role(Role::Status)
        .aria_label(message.to_owned())
        .test_support()
        .w_full()
        .min_w_0()
        .text_size(px(theme::font_sub()))
        .line_height(relative(1.45))
        .text_color(theme::OK)
        .whitespace_normal()
        .child(message.to_owned())
        .into_any_element()
}

fn lifecycle_alert(selector: &'static str, message: &str) -> AnyElement {
    div()
        .id(selector)
        .debug_selector(move || selector.into())
        .role(Role::Alert)
        .aria_label(message.to_owned())
        .test_support()
        .w_full()
        .min_w_0()
        .px(px(theme::scaled(10.)))
        .py(px(theme::scaled(8.)))
        .rounded(px(6.))
        .border_1()
        .border_color(theme::DANGER)
        .bg(theme::well())
        .text_size(px(theme::font_sub()))
        .line_height(relative(1.45))
        .text_color(theme::DANGER)
        .whitespace_normal()
        .child(message.to_owned())
        .into_any_element()
}

fn lifecycle_notice_banner(message: &str) -> AnyElement {
    div()
        .id("flow-repo-lifecycle-notice")
        .debug_selector(|| "flow-repo-lifecycle-notice".into())
        .role(Role::Status)
        .aria_label(message.to_owned())
        .test_support()
        .w_full()
        .min_w_0()
        .px(px(theme::scaled(10.)))
        .py(px(theme::scaled(8.)))
        .rounded(px(6.))
        .border_1()
        .border_color(theme::hairline())
        .bg(theme::well())
        .text_size(px(theme::font_sub()))
        .line_height(relative(1.45))
        .text_color(theme::text_muted())
        .whitespace_normal()
        .child(message.to_owned())
        .into_any_element()
}

/// A keyboard-operable dialog action: a button with an accessible name, a
/// visible focus treatment and Enter/Space activation.
fn lifecycle_button(
    selector: &'static str,
    label: impl Into<SharedString>,
    kind: LifecycleButtonKind,
    enabled: bool,
    cx: &mut Context<RepoFlowsView>,
    activate: impl Fn(&mut RepoFlowsView, &mut Window, &mut Context<RepoFlowsView>) + 'static,
) -> AnyElement {
    let label: SharedString = label.into();
    let accessible = if enabled {
        label.to_string()
    } else {
        format!("{label}, unavailable")
    };
    let activate: FlowAction = Rc::new(activate);
    let click_activate = Rc::clone(&activate);
    let key_activate = activate;
    let mut button = div()
        .id(selector)
        .debug_selector(move || selector.into())
        .a11y_button(accessible)
        .test_support()
        .flex_shrink_0()
        .h(px(theme::scaled(30.)))
        .px(px(theme::scaled(12.)))
        .flex()
        .items_center()
        .justify_center()
        .gap(px(6.))
        .rounded(px(6.))
        .text_size(px(theme::font_control()))
        .font_weight(FontWeight::MEDIUM)
        .child(label);
    button = match kind {
        LifecycleButtonKind::Primary => button.bg(theme::accent()).text_color(theme::on_accent()),
        LifecycleButtonKind::Danger => button
            .bg(theme::DANGER)
            .text_color(warpui_kit_core::palette::ON_DANGER),
        LifecycleButtonKind::Quiet => button
            .border_1()
            .border_color(theme::line_strong())
            .bg(theme::panel())
            .text_color(theme::text()),
    };
    if enabled {
        button = button
            .cursor_pointer()
            .tab_index(0)
            .focus_visible(|style| style.bg(theme::raised()))
            .hover(|style| style.opacity(0.9))
            .on_click(cx.listener(move |this, _, window, cx| {
                cx.stop_propagation();
                click_activate(this, window, cx);
            }))
            .on_key_down(cx.listener(move |this, event: &KeyDownEvent, window, cx| {
                if matches!(event.keystroke.key.as_str(), "enter" | "space" | " ") {
                    cx.stop_propagation();
                    key_activate(this, window, cx);
                }
            }));
    } else {
        button = button.opacity(0.5);
    }
    button.into_any_element()
}

/// One row of the flow-card overflow menu: a real menu item with its own
/// focus stop, arrow traversal and Esc returning to the trigger.
fn flow_menu_row(
    selector: &'static str,
    label: &'static str,
    glyph: &'static str,
    destructive: bool,
    slot: (usize, FocusHandle),
    cx: &mut Context<RepoFlowsView>,
    activate: impl Fn(&mut RepoFlowsView, &mut Window, &mut Context<RepoFlowsView>) + 'static,
) -> AnyElement {
    let (index, handle) = slot;
    let ink = if destructive {
        theme::DANGER
    } else {
        theme::text_dim()
    };
    let text_color = if destructive {
        theme::DANGER
    } else {
        theme::text()
    };
    let activate: FlowAction = Rc::new(activate);
    let click_activate = Rc::clone(&activate);
    let key_activate = activate;
    div()
        .id(selector)
        .debug_selector(move || selector.into())
        .a11y_menu_item(label)
        .test_support()
        .flex()
        .items_center()
        .justify_between()
        .gap(px(theme::scaled(12.)))
        .min_h(px(theme::scaled(32.)))
        .px(px(theme::scaled(12.)))
        .rounded(px(6.))
        .cursor_pointer()
        .tab_index(0)
        .track_focus(&handle)
        .focus_visible(|style| style.bg(theme::raised()))
        .hover(|style| style.bg(theme::raised()))
        .text_size(px(theme::font_control()))
        .font_weight(FontWeight::MEDIUM)
        .text_color(text_color)
        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .on_click(cx.listener(move |this, _, window, cx| {
            cx.stop_propagation();
            click_activate(this, window, cx);
        }))
        .on_key_down(cx.listener(move |this, event: &KeyDownEvent, window, cx| {
            match event.keystroke.key.as_str() {
                "enter" | "space" | " " => {
                    cx.stop_propagation();
                    key_activate(this, window, cx);
                }
                "escape" => {
                    cx.stop_propagation();
                    this.close_flow_menu(window, cx);
                }
                "down" => {
                    cx.stop_propagation();
                    this.move_menu_row(index, true, window, cx);
                }
                "up" => {
                    cx.stop_propagation();
                    this.move_menu_row(index, false, window, cx);
                }
                _ => {}
            }
        }))
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(theme::scaled(10.)))
                .min_w_0()
                .child(icon(glyph, px(16.), ink))
                .child(div().min_w_0().child(label)),
        )
        .into_any_element()
}

/// A checkbox-like row a person toggles with a click or Enter/Space.
fn toggle_row(
    selector: &'static str,
    checked: bool,
    label: &'static str,
    cx: &mut Context<RepoFlowsView>,
    toggle: impl Fn(&mut RepoFlowsView, &mut Context<RepoFlowsView>) + 'static,
) -> AnyElement {
    let accessible = format!(
        "{label}, {}",
        if checked { "checked" } else { "not checked" }
    );
    let toggle: FlowToggle = Rc::new(toggle);
    let click_toggle = Rc::clone(&toggle);
    let key_toggle = toggle;
    div()
        .id(selector)
        .debug_selector(move || selector.into())
        .a11y_toggle(accessible, checked)
        .test_support()
        .flex()
        .items_center()
        .gap(px(8.))
        .w_full()
        .min_w_0()
        .cursor_pointer()
        .tab_index(0)
        .rounded(px(6.))
        .px(px(theme::scaled(4.)))
        .py(px(theme::scaled(4.)))
        .focus_visible(|style| style.bg(theme::raised()))
        .hover(|style| style.bg(theme::raised()))
        .on_click(cx.listener(move |this, _, _, cx| {
            cx.stop_propagation();
            click_toggle(this, cx);
        }))
        .on_key_down(cx.listener(move |this, event: &KeyDownEvent, _, cx| {
            if matches!(event.keystroke.key.as_str(), "enter" | "space" | " ") {
                cx.stop_propagation();
                key_toggle(this, cx);
            }
        }))
        .child(
            div()
                .font_family(theme::code_font())
                .text_size(px(theme::font_micro()))
                .text_color(theme::text_muted())
                .child(if checked { "[x]" } else { "[ ]" }),
        )
        .child(
            div()
                .text_size(px(theme::font_sub()))
                .text_color(theme::text())
                .whitespace_normal()
                .child(label),
        )
        .into_any_element()
}

/// Derive `-copy` from a flow id, staying within the id grammar and length.
fn suggest_copy_id(old_id: &str) -> String {
    let mut base = String::new();
    let mut dash = false;
    for character in old_id.chars() {
        if character.is_ascii_alphanumeric() {
            if dash && !base.is_empty() {
                base.push('-');
            }
            base.push(character.to_ascii_lowercase());
            dash = false;
        } else {
            dash = true;
        }
    }
    let base = base.trim_matches('-').to_owned();
    let base = if base.is_empty() {
        "flow".to_owned()
    } else if base
        .chars()
        .next()
        .is_some_and(|character| character.is_ascii_alphabetic())
    {
        base
    } else {
        format!("flow-{base}")
    };
    let suffix = "-copy";
    let max_prefix = MAX_ID_LEN.saturating_sub(suffix.len());
    let prefix = if base.len() > max_prefix {
        base[..max_prefix].trim_end_matches('-')
    } else {
        base.as_str()
    };
    if prefix.is_empty() {
        "flow-copy".to_owned()
    } else {
        format!("{prefix}{suffix}")
    }
}

fn debris_scope(item: &gc::GcItem) -> String {
    match (&item.issue, item.task) {
        (Some(issue), Some(task)) => format!("{issue} · task {task:02}"),
        (Some(issue), None) => issue.clone(),
        (None, Some(task)) => format!("task {task:02}"),
        (None, None) => "repository".to_owned(),
    }
}

fn debris_item_accessible(item: &gc::GcItem, selected: bool) -> String {
    let state = if !item.selectable {
        "blocked"
    } else if selected {
        "selected"
    } else {
        "not selected"
    };
    let merged = match item.merged {
        Some(true) => ", merged",
        Some(false) => ", unmerged",
        None => "",
    };
    format!(
        "{}: {}, {}{merged}, {}",
        item.kind.label(),
        debris_scope(item),
        state,
        item.reason
    )
}

impl Render for RepoFlowsView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let root = div()
            .id("flow-repo-flows")
            .debug_selector(|| "flow-repo-flows".into())
            .track_focus(&self.root_focus)
            .relative()
            .flex()
            .flex_col()
            .flex_1()
            .w_full()
            .min_w_0()
            .min_h_0()
            .bg(theme::surface());
        let Some(repo) = self.snapshot.repo(&self.repo_path).cloned() else {
            let title = self.repo_path.file_name().map_or_else(
                || store::display_path(&self.repo_path),
                |name| name.to_string_lossy().into_owned(),
            );
            return root
                .child(self.render_header(title, None, false, cx))
                .child(
                    div()
                        .id("flow-repo-flows-scroll")
                        .debug_selector(|| "flow-repo-flows-scroll".into())
                        .flex()
                        .flex_col()
                        .flex_1()
                        .min_h_0()
                        .overflow_y_scroll()
                        .px(px(theme::scaled(shell::DETAIL_PADDING)))
                        .py(px(16.))
                        .child(
                            div()
                                .id("flow-repo-flows-missing")
                                .debug_selector(|| "flow-repo-flows-missing".into())
                                .role(Role::Status)
                                .aria_label("This repository is no longer in the list.")
                                .test_support()
                                .flex()
                                .flex_col()
                                .gap(px(4.))
                                .p(px(theme::scaled(14.)))
                                .rounded(px(theme::scaled(10.)))
                                .border_1()
                                .border_color(theme::hairline())
                                .bg(theme::panel())
                                .child(
                                    div()
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(theme::text())
                                        .child("Repository not found"),
                                )
                                .child(div().text_color(theme::text_dim()).child(
                                    "This repository is no longer in the list. Select a \
                                     repository or add one from the list pane.",
                                )),
                        ),
                );
        };
        let title = repo.name.clone();
        let count = repo.flow_count();
        let create_default = count == 0 && repo.flows_problem.is_none();
        let header = self.render_header(title, Some(count), create_default, cx);
        let body = self.render_landing(&repo, cx);
        let mut root = root.child(header).child(
            div()
                .id("flow-repo-flows-scroll")
                .debug_selector(|| "flow-repo-flows-scroll".into())
                .flex()
                .flex_col()
                .flex_1()
                .min_h_0()
                .overflow_y_scroll()
                .px(px(theme::scaled(shell::DETAIL_PADDING)))
                .pt(px(theme::scaled(18.)))
                .pb(px(theme::scaled(28.)))
                .child(body),
        );
        if let Some(menu) = self.render_flow_menu(cx) {
            root = root.child(menu);
        }
        if let Some(dialog) = self.render_dialog(window, cx) {
            root = root.child(dialog);
        }
        root
    }
}

// ---- page header pieces ----------------------------------------------------

/// The plain **Back to repositories** link at the top of the page header.
fn back_link(cx: &mut Context<RepoFlowsView>) -> AnyElement {
    div()
        .id("flow-repo-flows-back")
        .debug_selector(|| "flow-repo-flows-back".into())
        .a11y_button("Back to runs")
        .test_support()
        .cursor_pointer()
        .tab_index(0)
        .flex()
        .items_center()
        .gap(px(4.))
        .h(px(theme::scaled(24.)))
        .px(px(theme::scaled(4.)))
        .ml(px(-4.))
        .rounded(px(6.))
        .text_size(px(theme::font_sub()))
        .text_color(theme::text_muted())
        .hover(|style| style.text_color(theme::text()))
        .focus_visible(|style| style.bg(theme::raised()))
        .on_click(cx.listener(|_this, _, _, cx| {
            cx.emit(RepoFlowsEvent::BackToRepositories);
        }))
        .on_key_down(cx.listener(|_this, event: &KeyDownEvent, _, cx| {
            if matches!(event.keystroke.key.as_str(), "enter" | "space" | " ") {
                cx.emit(RepoFlowsEvent::BackToRepositories);
                cx.stop_propagation();
            }
        }))
        .child(icon(
            "icons/icon-arrow-left.svg",
            px(theme::icon_tiny()),
            theme::text_muted(),
        ))
        .child("Back to runs")
        .into_any_element()
}

/// The primary **New flow** button in the page header. It is drawn only while
/// the composer is closed.
fn new_flow_button(cx: &mut Context<RepoFlowsView>) -> AnyElement {
    div()
        .debug_selector(|| "flow-repo-flows-new".into())
        .flex_shrink_0()
        .child(controls::button_with_icon(
            "flow-repo-flows-new-button",
            "New flow",
            controls::BtnKind::Primary(theme::on_accent()),
            theme::accent(),
            theme::font_control(),
            true,
            controls::ButtonIcon(
                icon(
                    "icons/icon-plus.svg",
                    px(theme::icon_small()),
                    theme::on_accent(),
                )
                .into_any_element(),
            ),
            cx.listener(|this, _, window, cx| this.open_composer(window, cx)),
        ))
        .into_any_element()
}

/// Import a flow from pasted TOML or a file path. It writes nothing itself:
/// the dialog's Import action calls the engine's validated `import_flow`.
fn import_flow_button(cx: &mut Context<RepoFlowsView>) -> AnyElement {
    div()
        .debug_selector(|| "flow-repo-import-flow".into())
        .flex_shrink_0()
        .child(controls::button(
            "flow-repo-import-flow-button",
            "Import flow",
            controls::BtnKind::Chip,
            theme::accent(),
            theme::font_control(),
            true,
            cx.listener(|this, _, window, cx| this.begin_import_dialog(window, cx)),
        ))
        .into_any_element()
}

/// The manual first-flow entry on a repository with no flows: opens the
/// flow-scoped editor on the legacy slot with the shipped default menu. It
/// needs no Warp Agent session and writes nothing until Save.
fn create_default_button(cx: &mut Context<RepoFlowsView>) -> AnyElement {
    div()
        .debug_selector(|| "flow-repo-create-default".into())
        .flex_shrink_0()
        .child(controls::button(
            "flow-repo-create-default-button",
            "Create from default menu",
            controls::BtnKind::Chip,
            theme::accent(),
            theme::font_control(),
            true,
            cx.listener(|this, _, _, cx| {
                cx.emit(RepoFlowsEvent::CreateFirstFlow {
                    repo: this.repo_path.clone(),
                });
            }),
        ))
        .into_any_element()
}

/// The flow-icon count line under the repository title.
fn meta_line(count: usize) -> AnyElement {
    let label = plural(count, "flow");
    div()
        .id("flow-repo-flows-meta")
        .debug_selector(|| "flow-repo-flows-meta".into())
        .flex()
        .items_center()
        .gap(px(6.))
        .child(icon(
            "icons/icon-flow.svg",
            px(theme::scaled(14.)),
            theme::text_muted(),
        ))
        .child(
            div()
                .id("flow-repo-flows-count")
                .debug_selector(|| "flow-repo-flows-count".into())
                .role(Role::Status)
                .aria_label(label.clone())
                .test_support()
                .text_size(px(theme::font_sub()))
                .text_color(theme::text_muted())
                .child(label),
        )
        .into_any_element()
}

/// The **Open in Station** action in the strip's first row. It deep-links the
/// current repository to the sibling app for a person and is never part of any
/// run or facts path.
fn station_action(station_path: &Path, cx: &mut Context<RepoFlowsView>) -> AnyElement {
    let click_path = station_path.to_path_buf();
    let key_path = station_path.to_path_buf();
    div()
        .id("flow-repo-station")
        .debug_selector(|| "flow-repo-station".into())
        .a11y_button("Open in Station")
        .test_support()
        .cursor_pointer()
        .tab_index(0)
        .flex()
        .items_center()
        .gap(px(4.))
        .h(px(theme::scaled(24.)))
        .px(px(theme::scaled(4.)))
        .rounded(px(6.))
        .text_size(px(theme::font_micro()))
        .text_color(theme::text_muted())
        .hover(|style| style.text_color(theme::text()))
        .focus_visible(|style| style.bg(theme::raised()))
        .on_click(cx.listener(move |_this, _, _, _| {
            crate::ui::repos::open_station_repo(&click_path);
        }))
        .on_key_down(cx.listener(move |_this, event: &KeyDownEvent, _, cx| {
            if matches!(event.keystroke.key.as_str(), "enter" | "space" | " ") {
                crate::ui::repos::open_station_repo(&key_path);
                cx.stop_propagation();
            }
        }))
        .child(icon(
            "icons/icon-external.svg",
            px(theme::scaled(12.)),
            theme::text_muted(),
        ))
        .child("Open in Station")
        .into_any_element()
}

// ---- repository strip ------------------------------------------------------

/// The quiet state before a reading exists (the view normally requests one at
/// construction).
fn facts_idle(path_display: &str) -> AnyElement {
    let label = "Repository details have not been loaded.";
    div()
        .id("flow-repo-flows-facts-idle")
        .debug_selector(|| "flow-repo-flows-facts-idle".into())
        .role(Role::Status)
        .aria_label(label)
        .test_support()
        .flex()
        .items_center()
        .flex_wrap()
        .gap(px(8.))
        .w_full()
        .min_w_0()
        .child(path_fact(path_display.to_owned()))
        .child(
            div()
                .text_size(px(theme::font_micro()))
                .text_color(theme::text_muted())
                .child(label),
        )
        .into_any_element()
}

/// The loading state for `path`, shown while the background probe runs.
fn facts_loading(path: &Path) -> AnyElement {
    let display = store::display_path(path);
    let label = format!("Reading repository details from {display}");
    div()
        .id("flow-repo-flows-facts-loading")
        .debug_selector(|| "flow-repo-flows-facts-loading".into())
        .role(Role::Status)
        .aria_label(label)
        .test_support()
        .flex()
        .items_center()
        .flex_wrap()
        .gap(px(8.))
        .w_full()
        .min_w_0()
        .child(path_fact(display))
        .child(
            div()
                .text_size(px(theme::font_micro()))
                .text_color(theme::text_muted())
                .child("Reading repository details…"),
        )
        .into_any_element()
}

/// The honest failure state, compact. The cards and New flow never depend on it.
fn facts_error(path: &Path, message: &str) -> AnyElement {
    let display = store::display_path(path);
    let summary = format!("Repository details could not be read for {display}.");
    let label = format!("{summary} {message}");
    div()
        .id("flow-repo-flows-facts-error")
        .debug_selector(|| "flow-repo-flows-facts-error".into())
        .role(Role::Alert)
        .aria_label(label)
        .test_support()
        .flex()
        .flex_col()
        .gap(px(4.))
        .w_full()
        .min_w_0()
        .child(
            div()
                .flex()
                .items_center()
                .flex_wrap()
                .gap(px(8.))
                .w_full()
                .min_w_0()
                .child(path_fact(display)),
        )
        .child(
            div()
                .text_size(px(theme::font_micro()))
                .line_height(relative(1.3))
                .font_weight(FontWeight::MEDIUM)
                .text_color(theme::DANGER)
                .child(summary),
        )
        .child(
            div()
                .min_w_0()
                .whitespace_normal()
                .text_size(px(theme::font_micro()))
                .line_height(relative(1.45))
                .text_color(theme::text_muted())
                .child(message.to_owned()),
        )
        .into_any_element()
}

/// The ready reading: the design's two rows under the head.
fn facts_ready(facts: &RepoFacts) -> AnyElement {
    let mut strip = div()
        .debug_selector(|| "flow-repo-flows-facts-ready".into())
        .flex()
        .flex_col()
        .gap(px(5.))
        .w_full()
        .min_w_0()
        .child(facts_row_one(facts));
    if let Some(note) = facts_note(facts) {
        strip = strip.child(facts_banner(&note));
    }
    strip = strip.child(facts_row_two(facts));
    strip.into_any_element()
}

/// The strip's first row: folder path, branch, working-tree and (when
/// meaningful) sync pills, then the **Open in Station** action at the right.
fn facts_row_one(facts: &RepoFacts) -> AnyElement {
    let mut row = div()
        .flex()
        .items_center()
        .flex_wrap()
        .gap_x(px(8.))
        .gap_y(px(4.))
        .w_full()
        .min_w_0()
        .child(icon(
            "icons/icon-folder.svg",
            px(theme::scaled(14.)),
            theme::accent_ink(),
        ))
        .child(path_fact(facts.display_path.clone()));
    if facts.is_git {
        row = row
            .child(branch_pill(&facts.branch))
            .child(tree_pill(facts.working_tree));
        if let Some((text, aria)) = sync_pill_text(facts.sync) {
            row = row.child(fact_pill(
                "flow-repo-flows-fact-sync",
                aria,
                theme::text_dim(),
                vec![div().child(text).into_any_element()],
            ));
        }
    }
    row.into_any_element()
}

/// The strip's second row: owner/repo, language/build and the last commit
/// (hash, subject, age), separated by the design's dot. A non-git folder only
/// carries its real file facts (language/build).
fn facts_row_two(facts: &RepoFacts) -> AnyElement {
    let mut segments: Vec<AnyElement> = Vec::new();
    if facts.is_git {
        let aria = format!("Remote / owner: {}", remote_words(facts.origin.as_ref()));
        let display = remote_display(facts.origin.as_ref());
        segments.push(fact_segment(
            "flow-repo-flows-fact-remote",
            aria,
            vec![div().child(display).into_any_element()],
        ));
    }
    let language = language_build_words(facts.language_build.as_ref());
    segments.push(fact_segment(
        "flow-repo-flows-fact-language",
        format!("Language / build: {language}"),
        vec![div().child(language).into_any_element()],
    ));
    if facts.is_git {
        segments.push(commit_segment(facts.last_commit.as_ref()));
    }
    let mut row = div()
        .flex()
        .items_center()
        .flex_wrap()
        .gap_x(px(8.))
        .gap_y(px(2.))
        .w_full()
        .min_w_0();
    let mut first = true;
    for segment in segments {
        if !first {
            row = row.child(
                div()
                    .text_size(px(theme::font_micro()))
                    .text_color(theme::line_strong())
                    .child("·"),
            );
        }
        row = row.child(segment);
        first = false;
    }
    row.into_any_element()
}

/// The visible owner/repo form of the origin remote; an unparseable remote
/// keeps its honest URL/host form and no remote says so.
fn remote_display(origin: Option<&Remote>) -> String {
    match origin {
        Some(Remote {
            owner_repo: Some(owner_repo),
            ..
        }) => format!("{} / {}", owner_repo.owner, owner_repo.repo),
        Some(remote) => remote_words(Some(remote)),
        None => remote_words(None),
    }
}

fn commit_segment(commit: Option<&LastCommit>) -> AnyElement {
    let aria = format!("Last commit: {}", last_commit_words(commit));
    let mut children: Vec<AnyElement> = Vec::new();
    if let Some(commit) = commit {
        children.push(
            div()
                .font_family(theme::code_font())
                .font_weight(FontWeight::MEDIUM)
                .text_color(theme::text_dim())
                .child(commit.short_hash.clone())
                .into_any_element(),
        );
        children.push(
            div()
                .min_w_0()
                .max_w(px(theme::scaled(360.)))
                .truncate()
                .child(commit.subject.clone())
                .into_any_element(),
        );
        if let Some(age) = commit_age(commit) {
            children.push(
                div()
                    .flex_shrink_0()
                    .text_color(theme::text_muted())
                    .child(format!("· {age}"))
                    .into_any_element(),
            );
        }
    } else {
        children.push(div().child("No commits yet").into_any_element());
    }
    fact_segment("flow-repo-flows-fact-commit", aria, children)
}

/// One compact fact segment, with its full name in the accessible label.
fn fact_segment(selector: &'static str, aria: String, children: Vec<AnyElement>) -> AnyElement {
    let mut segment = div()
        .id(selector)
        .debug_selector(move || selector.into())
        .role(Role::Group)
        .aria_label(aria)
        .test_support()
        .flex()
        .items_center()
        .gap(px(4.))
        .min_w_0()
        .text_size(px(theme::font_micro()))
        .text_color(theme::text_dim());
    for child in children {
        segment = segment.child(child);
    }
    segment.into_any_element()
}

/// The folder path on the strip's first row, monospaced and truncated with the
/// whole path in its tooltip and accessible label.
fn path_fact(display: String) -> AnyElement {
    let tooltip = display.clone();
    let aria = format!("Repository path: {display}");
    div()
        .id("flow-repo-flows-fact-root")
        .debug_selector(|| "flow-repo-flows-fact-root".into())
        .role(Role::Group)
        .aria_label(aria)
        .test_support()
        .font_family(theme::code_font())
        .text_size(px(theme::font_micro()))
        .text_color(theme::text_dim())
        .min_w_0()
        .max_w(px(theme::scaled(520.)))
        .truncate()
        .tooltip(tooltip_text(tooltip))
        .child(display)
        .into_any_element()
}

fn branch_pill(branch: &Branch) -> AnyElement {
    let words = branch_words(branch);
    fact_pill(
        "flow-repo-flows-fact-branch",
        format!("Branch: {words}"),
        theme::text_dim(),
        vec![
            icon(
                "icons/icon-branch.svg",
                px(theme::scaled(12.)),
                theme::BRANCH,
            )
            .into_any_element(),
            div().child(words).into_any_element(),
        ],
    )
}

fn tree_pill(tree: WorkingTree) -> AnyElement {
    let words = working_tree_words(tree);
    let color = match tree {
        WorkingTree::Clean => theme::OK,
        WorkingTree::Uncommitted(_) => theme::CHANGES,
        WorkingTree::Unknown => theme::text_muted(),
    };
    fact_pill(
        "flow-repo-flows-fact-tree",
        format!("Working tree: {words}"),
        color,
        vec![
            div()
                .flex_shrink_0()
                .w(px(theme::scaled(6.)))
                .h(px(theme::scaled(6.)))
                .rounded_full()
                .bg(color)
                .into_any_element(),
            div().child(words).into_any_element(),
        ],
    )
}

/// The visible and accessible wording of the sync pill, or `None` when there
/// is nothing meaningful to say (an in-sync or unknown tracking state).
fn sync_pill_text(sync: Sync) -> Option<(String, String)> {
    let visible = match sync {
        Sync::InSync => return None,
        Sync::Ahead(ahead) => format!("ahead {ahead}"),
        Sync::Behind(behind) => format!("behind {behind}"),
        Sync::Diverged { ahead, behind } => format!("ahead {ahead}, behind {behind}"),
        Sync::NoUpstream => "no upstream".to_owned(),
        Sync::NoRemote => "no remote".to_owned(),
        Sync::Unknown => return None,
    };
    Some((visible, format!("Sync: {}", sync_words(sync))))
}

/// One pill on the strip's first row, with its full fact in the accessible
/// label.
fn fact_pill(
    selector: &'static str,
    aria: String,
    color: gpui::Rgba,
    children: Vec<AnyElement>,
) -> AnyElement {
    let mut pill = div()
        .id(selector)
        .debug_selector(move || selector.into())
        .role(Role::Group)
        .aria_label(aria)
        .test_support()
        .flex()
        .items_center()
        .gap(px(4.))
        .h(px(theme::scaled(20.)))
        .px(px(theme::scaled(7.)))
        .rounded_full()
        .border_1()
        .border_color(theme::border_light())
        .bg(theme::well())
        .text_size(px(theme::font_micro()))
        .text_color(color)
        .min_w_0();
    for child in children {
        pill = pill.child(child);
    }
    pill.into_any_element()
}

/// The non-git note inside the strip: the same wording as the Add page.
fn facts_banner(note: &str) -> AnyElement {
    div()
        .id("flow-repo-flows-non-git")
        .debug_selector(|| "flow-repo-flows-non-git".into())
        .role(Role::Status)
        .aria_label(note.to_owned())
        .test_support()
        .flex()
        .items_center()
        .gap(px(6.))
        .w_full()
        .min_w_0()
        .text_size(px(theme::font_micro()))
        .text_color(theme::text_muted())
        .child(icon(
            "icons/icon-info.svg",
            px(theme::scaled(12.)),
            theme::text_muted(),
        ))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .whitespace_normal()
                .child(note.to_owned()),
        )
        .into_any_element()
}

// ---- Needs you / Open in / Status card pieces ------------------------------

/// One landing card: a small heading (`Needs you`, `Open in`, `Status`) above
/// its rows, in the same hairline panel the flow cards use. The heading is a
/// heading role, not a status line, so a probe reads it by name.
fn card(selector: &'static str, title: &'static str, body: AnyElement) -> AnyElement {
    div()
        .id(selector)
        .debug_selector(move || selector.into())
        .flex()
        .flex_col()
        .gap(px(8.))
        .w_full()
        .min_w_0()
        .px(px(theme::scaled(12.)))
        .py(px(theme::scaled(10.)))
        .rounded(px(theme::scaled(2.)))
        .border_1()
        .border_color(theme::hairline())
        .bg(theme::panel())
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(6.))
                .w_full()
                .min_w_0()
                .child(
                    div()
                        .id(SharedString::from(format!("{selector}-title")))
                        .debug_selector(move || format!("{selector}-title"))
                        .role(Role::Heading)
                        .aria_label(title)
                        .test_support()
                        .text_size(px(theme::font_micro()))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(theme::text_muted())
                        .child(title),
                )
                .into_any_element(),
        )
        .child(body)
        .into_any_element()
}

/// The whole-card sentence when nothing needs a person: `Nothing needs you ·
/// N flows · clean` — attention word, flow count in the one plural rule, tree
/// word.
fn needs_you_nothing(flows: usize) -> AnyElement {
    let label = format!("Nothing needs you · {} · clean", plural(flows, "flow"));
    div()
        .id("flow-repo-needs-you-nothing")
        .debug_selector(|| "flow-repo-needs-you-nothing".into())
        .role(Role::Status)
        .aria_label(label.clone())
        .test_support()
        .w_full()
        .min_w_0()
        .text_size(px(theme::font_sub()))
        .text_color(theme::text_muted())
        .child(label)
        .into_any_element()
}

/// The `uncommitted changes` row: informational, never a button. The person
/// cleans up in their editor or terminal; the Status card states the count.
fn needs_you_dirty() -> AnyElement {
    div()
        .id("flow-repo-needs-you-dirty")
        .debug_selector(|| "flow-repo-needs-you-dirty".into())
        .role(Role::Status)
        .aria_label("uncommitted changes")
        .test_support()
        .flex()
        .items_center()
        .gap(px(8.))
        .w_full()
        .min_w_0()
        .px(px(theme::scaled(10.)))
        .py(px(theme::scaled(7.)))
        .rounded(px(theme::scaled(2.)))
        .border_1()
        .border_color(theme::hairline())
        .bg(theme::well())
        .child(
            div()
                .flex_1()
                .min_w_0()
                .text_size(px(theme::font_sub()))
                .text_color(theme::text())
                .child("uncommitted changes"),
        )
        .into_any_element()
}

// ---- flows section ---------------------------------------------------------

/// The honest discovery problem banner: the flow set could not be discovered
/// (for example two files claimed one identity), so no cards are fabricated.
fn flows_problem(message: &str) -> AnyElement {
    let words = format!("Flows could not be discovered: {message}");
    div()
        .id("flow-repo-flows-problem")
        .debug_selector(|| "flow-repo-flows-problem".into())
        .role(Role::Alert)
        .aria_label(words.clone())
        .test_support()
        .flex()
        .items_start()
        .gap(px(8.))
        .w_full()
        .min_w_0()
        .rounded(px(6.))
        .bg(theme::well())
        .border_1()
        .border_color(theme::DANGER)
        .px(px(10.))
        .py(px(8.))
        .text_size(px(theme::font_sub()))
        .line_height(relative(1.45))
        .child(icon(
            "icons/icon-info.svg",
            px(theme::icon_tiny()),
            theme::DANGER,
        ))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .whitespace_normal()
                .text_color(theme::DANGER)
                .child(words),
        )
        .into_any_element()
}

/// The honest no-flow state: the design's quiet "No flows yet." line under
/// the composer, with the manual default-menu route named. The repository view
/// never fabricates a card. When the composer is closed, a second button here
/// offers the same editor route as the header; when it is open the header
/// button carries it, so the page never shows two identical selectors. A
/// one-click **Set up the example flow** action is always offered here: it
/// emits the same [`RepoFlowsEvent::CreateFirstFlow`] route into the manual
/// first-flow editor, so a newcomer can open the shipped example without
/// finding the header button or an Agent composer first.
fn flows_empty(with_button: bool, cx: &mut Context<RepoFlowsView>) -> AnyElement {
    let mut body = div()
        .flex()
        .flex_col()
        .items_start()
        .gap(px(8.))
        .w_full()
        .min_w_0()
        .text_size(px(theme::font_sub()))
        .line_height(relative(1.45))
        .text_color(theme::text_muted())
        .child(
            "No flows yet. Use **Create from default menu** to start from the shipped menu \
             without an Agent, or describe a flow for Warp Agent above.",
        )
        .child(
            div()
                .debug_selector(|| "flow-repo-empty-example".into())
                .child(controls::button(
                    "flow-repo-empty-example-button",
                    "Set up the example flow",
                    controls::BtnKind::Primary(theme::on_accent()),
                    theme::accent(),
                    theme::font_control(),
                    true,
                    cx.listener(|this, _, _, cx| {
                        cx.emit(RepoFlowsEvent::CreateFirstFlow {
                            repo: this.repo_path.clone(),
                        });
                    }),
                )),
        );
    if with_button {
        body = body.child(
            div()
                .debug_selector(|| "flow-repo-empty-create-default".into())
                .child(controls::button(
                    "flow-repo-empty-create-default-button",
                    "Create from default menu",
                    controls::BtnKind::Chip,
                    theme::accent(),
                    theme::font_control(),
                    true,
                    cx.listener(|this, _, _, cx| {
                        cx.emit(RepoFlowsEvent::CreateFirstFlow {
                            repo: this.repo_path.clone(),
                        });
                    }),
                )),
        );
    }
    div()
        .id("flow-repo-flows-empty")
        .debug_selector(|| "flow-repo-flows-empty".into())
        .role(Role::Status)
        .aria_label("No flows yet. Create one from the default menu without an Agent.")
        .test_support()
        .flex()
        .w_full()
        .min_w_0()
        .px(px(theme::scaled(4.)))
        .py(px(theme::scaled(16.)))
        .child(body)
        .into_any_element()
}

/// The card's right-aligned counts: `N steps · M gates`, or `N steps · no
/// gates` when the flow declares none, matching the design.
fn flow_counts_meta(flow: &FlowView) -> String {
    let gates = if flow.gates == 0 {
        "no gates".to_owned()
    } else {
        plural(flow.gates, "gate")
    };
    format!("{} · {gates}", plural(flow.steps, "step"))
}

/// The stable selector token of every card, in store order. A flow's id (or,
/// for an unreadable legacy file, its file stem) is slugged; a duplicate key
/// gets `-2`, `-3`, … so selectors stay unique and stable.
fn card_keys(flows: &[FlowView]) -> Vec<String> {
    let mut seen: HashMap<String, usize> = HashMap::new();
    flows
        .iter()
        .map(|flow| {
            let base = match &flow.id {
                Some(id) => slug(id),
                None => flow
                    .path
                    .file_stem()
                    .map(|stem| slug(&stem.to_string_lossy()))
                    .unwrap_or_else(|| "flow".to_owned()),
            };
            let count = seen.entry(base.clone()).or_insert(0);
            *count += 1;
            if *count == 1 {
                base
            } else {
                format!("{base}-{}", *count)
            }
        })
        .collect()
}

/// Lowercase, ASCII, dash-joined token for a selector.
fn slug(text: &str) -> String {
    let mut out = String::new();
    let mut dash = false;
    for ch in text.chars() {
        if ch.is_ascii_alphanumeric() {
            out.push(ch.to_ascii_lowercase());
            dash = false;
        } else if !dash && !out.is_empty() {
            out.push('-');
            dash = true;
        }
    }
    while out.ends_with('-') {
        out.pop();
    }
    if out.is_empty() {
        "flow".to_owned()
    } else {
        out
    }
}

/// Collapse a problem message to one line for an accessible name.
fn one_line(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

// ---- facts wording ---------------------------------------------------------
//
// The wording mirrors `repos_add`'s facts panel so the Add page and the
// repository strip name every field the same way. `repos_add` keeps those
// formatters private, so the shared non-git note is reused through
// `facts_note` and the field wording lives here.

fn branch_words(branch: &Branch) -> String {
    match branch {
        Branch::Named(name) => name.clone(),
        Branch::Detached { commit } => format!("Detached at {commit}"),
        Branch::Unborn(name) => format!("{name} (no commits yet)"),
        Branch::Unknown => "Unknown".to_owned(),
    }
}

fn working_tree_words(tree: WorkingTree) -> String {
    match tree {
        WorkingTree::Clean => "Clean".to_owned(),
        WorkingTree::Uncommitted(1) => "1 uncommitted file".to_owned(),
        WorkingTree::Uncommitted(files) => format!("{files} uncommitted files"),
        WorkingTree::Unknown => "Unknown".to_owned(),
    }
}

fn commits(count: u32) -> String {
    if count == 1 {
        "1 commit".to_owned()
    } else {
        format!("{count} commits")
    }
}

fn sync_words(sync: Sync) -> String {
    match sync {
        Sync::InSync => "In sync".to_owned(),
        Sync::Ahead(ahead) => format!("Ahead {}", commits(ahead)),
        Sync::Behind(behind) => format!("Behind {}", commits(behind)),
        Sync::Diverged { ahead, behind } => {
            format!("Ahead {}, behind {}", commits(ahead), commits(behind))
        }
        Sync::NoUpstream => "No upstream".to_owned(),
        Sync::NoRemote => "No remote".to_owned(),
        Sync::Unknown => "Unknown".to_owned(),
    }
}

fn remote_words(origin: Option<&Remote>) -> String {
    let Some(remote) = origin else {
        return "No origin remote".to_owned();
    };
    match (&remote.owner_repo, &remote.host) {
        (Some(owner_repo), Some(host)) => {
            format!("{}/{} · {host}", owner_repo.owner, owner_repo.repo)
        }
        (Some(owner_repo), None) => format!("{}/{}", owner_repo.owner, owner_repo.repo),
        (None, _) => remote.url.clone(),
    }
}

fn language_build_words(language_build: Option<&LanguageBuild>) -> String {
    match language_build {
        Some(LanguageBuild {
            language,
            build: Some(build),
        }) => format!("{language} · {build}"),
        Some(LanguageBuild {
            language,
            build: None,
        }) => language.clone(),
        None => "Unknown".to_owned(),
    }
}

fn commit_age(commit: &LastCommit) -> Option<String> {
    let age = store::age_words(Some(commit.time))?;
    Some(if age == "now" {
        age
    } else {
        format!("{age} ago")
    })
}

fn last_commit_words(commit: Option<&LastCommit>) -> String {
    let Some(commit) = commit else {
        return "No commits yet".to_owned();
    };
    let mut words = format!("{} · {}", commit.short_hash, commit.subject);
    if let Some(age) = commit_age(commit) {
        words.push_str(" · ");
        words.push_str(&age);
    }
    words
}
