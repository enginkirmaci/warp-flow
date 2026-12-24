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
//!   `flow-repo-flows-compose`, `flow-repo-flows-cards`
//! - `flow-repo-card-<key>` (a flow id, else its file stem, slugged; a
//!   duplicate gets `-2`, `-3`, …), with `-name`, `-meta`, `-chain`,
//!   and `-problem` children
//! - the embedded composer keeps its own `flow-compose-*` selectors
//!
//! A card's accessible name is `Open flow <name>, <steps/gates or problem>,
//! <source file>` and gains `, selected` while it is the selected card.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use gpui::prelude::*;
use gpui::{
    AnyElement, Context, Entity, EventEmitter, FontWeight, IntoElement, KeyDownEvent, Render, Role,
    SharedString, Window, div, px, relative,
};
use gpui_kit::TestSupportExt as _;
use warp_flow_core::flows::FlowRef;
use warpui_kit_core::tooltip::tooltip_text;
use warpui_kit_core::{A11y as _, controls, icon, shell};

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
    /// A **Needs you** row for a waiting/blocked run was activated. `key` is
    /// the run's identity in the store (its configured repository path and
    /// issue folder id). The parent opens that run with `FlowApp::open_run`,
    /// which pushes the repository view once so Back returns to it.
    OpenRun {
        /// The run's identity: configured repository path and issue folder.
        key: RunKey,
    },
    /// The composer added a flow through the engine's create-if-absent write.
    /// The composer has already closed and cleared its transient state. The
    /// parent refreshes its scan and calls [`RepoFlowsView::set_snapshot`] so
    /// the new card appears from the store; the view cannot build a card from
    /// this event alone because the event carries no graph.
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
        };
        view.request_facts(cx);
        if compose_open {
            view.offer_default_prompt(cx);
            let compose = view.compose.clone();
            compose.update(cx, |compose, cx| compose.focus_prompt(window, cx));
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

    // ---- rendering --------------------------------------------------------

    /// The page header: the **Back to repositories** link, the repository name
    /// and count line, and the primary **New flow** action while the composer
    /// is closed. The parent no longer draws a head above this view.
    fn render_header(
        &self,
        title: String,
        count: Option<usize>,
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
    fn render_landing(&self, repo: &RepoView, cx: &mut Context<Self>) -> AnyElement {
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
    fn render_flows(&self, repo: &RepoView, cx: &mut Context<Self>) -> AnyElement {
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
                column = column.child(flows_empty());
            }
        } else {
            column = column.child(self.render_cards(repo, cx));
        }
        column.into_any_element()
    }

    /// The flow cards from the snapshot, in store order (legacy slot first,
    /// then named flows), plain buttons with no edit or save controls.
    fn render_cards(&self, repo: &RepoView, cx: &mut Context<Self>) -> AnyElement {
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
            cards = cards.child(self.render_flow_card(key, flow, cx));
        }
        cards.into_any_element()
    }

    /// One flow card in the design's shape: a head row with the flow glyph,
    /// the name, the right-aligned step/gate counts and a chevron, then the
    /// kind-coloured chip chain (or the honest problem for an invalid flow).
    /// Clicking or Enter/Space selects the card and emits `OpenFlow`; there is
    /// no edit or save affordance.
    fn render_flow_card(&self, key: &str, flow: &FlowView, cx: &mut Context<Self>) -> AnyElement {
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
            .id(SharedString::from(base))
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
                    .child(label),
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
}

impl EventEmitter<RepoFlowsEvent> for RepoFlowsView {}

impl Render for RepoFlowsView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let root = div()
            .id("flow-repo-flows")
            .debug_selector(|| "flow-repo-flows".into())
            .flex()
            .flex_col()
            .flex_1()
            .w_full()
            .min_w_0()
            .min_h_0()
            .bg(theme::surface());
        let Some(repo) = self.snapshot.repo(&self.repo_path) else {
            let title = self.repo_path.file_name().map_or_else(
                || store::display_path(&self.repo_path),
                |name| name.to_string_lossy().into_owned(),
            );
            return root.child(self.render_header(title, None, cx)).child(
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
        let header = self.render_header(title, Some(count), cx);
        let body = self.render_landing(repo, cx);
        root.child(header).child(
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
        )
    }
}

// ---- page header pieces ----------------------------------------------------

/// The plain **Back to repositories** link at the top of the page header.
fn back_link(cx: &mut Context<RepoFlowsView>) -> AnyElement {
    div()
        .id("flow-repo-flows-back")
        .debug_selector(|| "flow-repo-flows-back".into())
        .a11y_button("Back to repositories")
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
        .child("Back to repositories")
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
/// the composer. The repository view never fabricates a card.
fn flows_empty() -> AnyElement {
    div()
        .id("flow-repo-flows-empty")
        .debug_selector(|| "flow-repo-flows-empty".into())
        .role(Role::Status)
        .aria_label("No flows yet.")
        .test_support()
        .flex()
        .items_center()
        .w_full()
        .min_w_0()
        .px(px(theme::scaled(4.)))
        .py(px(theme::scaled(16.)))
        .text_size(px(theme::font_sub()))
        .line_height(relative(1.45))
        .text_color(theme::text_muted())
        .child("No flows yet.")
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
