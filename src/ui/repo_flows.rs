//! The repository flow view: the body under the repository head — the
//! repository facts strip, the inline **New flow** composer and the flow cards.
//!
//! The view is a standalone GPUI entity composed for Task 16's repository
//! route. It owns the repository's `RepoView` snapshot, the facts panel and
//! the composer's open/closed placement; it never routes, never edits a flow
//! file, never scans the repository and never reads the filesystem, git or a
//! README inside render:
//!
//! - The **facts strip** renders the selected repository's real
//!   [`crate::repo_facts`] reading. The blocking probe runs on the background
//!   executor behind [`FactsProvider`]'s generation guard, after the
//!   deterministic [`FACTS_SETTLE_DELAY`] window; a headless probe advances the
//!   executor clock by that delay and then pumps until the reading settles.
//!   Loading, ready and error are honest states. With flows the strip stays
//!   compact and shows a bounded README excerpt; with no flows it expands and
//!   shows the whole README. A non-git folder reports the same note as the Add
//!   page and only its real file facts (language/build and README).
//! - The **flow cards** come from the scanned [`RepoView::flows`] and are
//!   rendered from that snapshot only. A card shows the flow's name/id,
//!   steps/gates, the compact step chain derived from its valid graph, its
//!   source file (`.flow/...`) and an honest problem state for a broken or
//!   unreadable flow. Cards are keyboard-reachable buttons with stable
//!   `flow-repo-card-*` selectors and an accessible name; clicking or pressing
//!   Enter/Space selects the card and emits [`RepoFlowsEvent::OpenFlow`]. There
//!   are no edit or save controls.
//! - The **New flow** action appears in the Flows head while the composer is
//!   closed. Opening it embeds the [`FlowCompose`] entity above the cards. This
//!   view owns one `FlowCompose` entity and builds it in
//!   [`RepoFlowsView::new`] from the same snapshot and the injected
//!   `Arc<dyn Authoring>`. With zero flows the composer starts expanded and
//!   the prompt takes focus. The cards remain rendered while the composer is
//!   composing, generating, showing a draft or reporting an error.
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
//! - The parent wraps the view under the repository head (`render_repo_detail`
//!   keeps the name/path/Open in Station head); the view renders only the
//!   body.
//!
//! # Stable debug selectors
//!
//! - `flow-repo-flows` (root), `flow-repo-flows-scroll`,
//!   `flow-repo-flows-missing`
//! - `flow-repo-flows-facts`, `flow-repo-flows-facts-title`,
//!   `flow-repo-flows-facts-source`, `flow-repo-flows-facts-loading`,
//!   `flow-repo-flows-facts-ready`, `flow-repo-flows-facts-error`,
//!   `flow-repo-flows-facts-idle`, `flow-repo-flows-non-git`,
//!   `flow-repo-flows-fact-<key>` (`root`, `branch`, `tree`, `sync`, `remote`,
//!   `language`, `commit`), `flow-repo-flows-readme`,
//!   `flow-repo-flows-readme-path`, `flow-repo-flows-readme-full`,
//!   `flow-repo-flows-readme-excerpt`, `flow-repo-flows-readme-excerpt-note`,
//!   `flow-repo-flows-readme-missing`, `flow-repo-flows-readme-empty`,
//!   `flow-repo-flows-readme-unavailable`
//! - `flow-repo-flows-head`, `flow-repo-flows-title`, `flow-repo-flows-count`,
//!   `flow-repo-flows-new`, `flow-repo-flows-problem`,
//!   `flow-repo-flows-empty`, `flow-repo-flows-compose`,
//!   `flow-repo-flows-cards`
//! - `flow-repo-card-<key>` (a flow id, else its file stem, slugged; a
//!   duplicate gets `-2`, `-3`, …), with `-name`, `-meta`, `-chain`,
//!   `-problem` and `-file` children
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
    self, Branch, FactsProvider, FactsRequest, FactsState, LanguageBuild, LastCommit, Readme,
    ReadmeProblem, Remote, RepoFacts, Sync, WorkingTree,
};
use crate::store::{self, FlowView, RepoView, Snapshot};
use crate::theme;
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

/// How much of a README the compact strip shows before saying it is an excerpt.
const COMPACT_README_LINES: usize = 3;
const COMPACT_README_CHARS: usize = 280;

/// What the repository flow view asks its parent to do; the view itself routes
/// nothing and writes nothing.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RepoFlowsEvent {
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
            let compose = view.compose.clone();
            compose.update(cx, |compose, cx| compose.focus_prompt(window, cx));
        }
        view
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

    /// The facts strip: a real reading, or an honest loading/error/missing
    /// state. It never performs I/O and the cards below never wait on it.
    fn render_facts(&self, repo: &RepoView) -> AnyElement {
        let has_flows = repo.flow_count() > 0;
        let mut card = div()
            .id("flow-repo-flows-facts")
            .debug_selector(|| "flow-repo-flows-facts".into())
            .flex()
            .flex_col()
            .gap(px(10.))
            .w_full()
            .min_w_0()
            .p(px(theme::scaled(14.)))
            .rounded(px(theme::scaled(10.)))
            .border_1()
            .border_color(theme::hairline())
            .bg(theme::panel())
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(2.))
                    .min_w_0()
                    .child(
                        div()
                            .id("flow-repo-flows-facts-title")
                            .debug_selector(|| "flow-repo-flows-facts-title".into())
                            .role(Role::Heading)
                            .aria_label("Repository facts")
                            .test_support()
                            .text_size(px(theme::font_heading()))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(theme::text())
                            .child("Repository facts"),
                    )
                    .child(
                        div()
                            .id("flow-repo-flows-facts-source")
                            .debug_selector(|| "flow-repo-flows-facts-source".into())
                            .role(Role::Group)
                            .aria_label(
                                "Read from the repository on this computer, never from Warp \
                                 Station.",
                            )
                            .test_support()
                            .text_size(px(theme::font_sub()))
                            .text_color(theme::text_muted())
                            .child(
                                "Read from the repository on this computer, never from Warp \
                                 Station.",
                            ),
                    ),
            );
        let state = match self.facts.state() {
            None => facts_idle(),
            Some(FactsState::Loading { path }) => facts_loading(path),
            Some(FactsState::Ready(facts)) => facts_ready(facts, !has_flows),
            Some(FactsState::Error { path, message }) => facts_error(path, message),
        };
        card = card.child(state);
        card.into_any_element()
    }

    /// The repository flow section: the head with the New flow action while the
    /// composer is closed, the composer when open, any discovery problem and
    /// the flow cards (or the honest empty state). Cards are always rendered
    /// independently of the composer's state.
    fn render_flows(&self, repo: &RepoView, cx: &mut Context<Self>) -> AnyElement {
        let count = repo.flow_count();
        let mut head = div()
            .debug_selector(|| "flow-repo-flows-head".into())
            .flex()
            .items_center()
            .gap(px(8.))
            .w_full()
            .min_w_0()
            .child(
                div()
                    .id("flow-repo-flows-title")
                    .debug_selector(|| "flow-repo-flows-title".into())
                    .role(Role::Heading)
                    .aria_label("Flows")
                    .test_support()
                    .text_size(px(theme::font_heading()))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(theme::text())
                    .child("Flows"),
            )
            .child(
                div()
                    .id("flow-repo-flows-count")
                    .debug_selector(|| "flow-repo-flows-count".into())
                    .role(Role::Status)
                    .aria_label(plural(count, "flow"))
                    .test_support()
                    .text_size(px(theme::font_sub()))
                    .text_color(theme::text_muted())
                    .child(plural(count, "flow")),
            )
            .child(div().flex_1());
        if !self.compose_open {
            head = head.child(
                div()
                    .debug_selector(|| "flow-repo-flows-new".into())
                    .flex_shrink_0()
                    .child(controls::button(
                        "flow-repo-flows-new-button",
                        "New flow",
                        controls::BtnKind::Chip,
                        theme::accent(),
                        theme::font_control(),
                        true,
                        cx.listener(|this, _, window, cx| this.open_composer(window, cx)),
                    )),
            );
        }

        let mut section = div()
            .flex()
            .flex_col()
            .gap(px(10.))
            .w_full()
            .min_w_0()
            .child(head);
        if let Some(problem) = &repo.flows_problem {
            section = section.child(flows_problem(problem));
        }
        if self.compose_open {
            section = section.child(
                div()
                    .debug_selector(|| "flow-repo-flows-compose".into())
                    .w_full()
                    .min_w_0()
                    .child(self.compose.clone()),
            );
        }
        if count == 0 {
            if repo.flows_problem.is_none() {
                section = section.child(flows_empty());
            }
        } else {
            section = section.child(self.render_cards(repo, cx));
        }
        section.into_any_element()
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
            .gap(px(10.))
            .w_full()
            .min_w_0();
        for (flow, key) in repo.flows.iter().zip(keys.iter()) {
            cards = cards.child(self.render_flow_card(key, flow, cx));
        }
        cards.into_any_element()
    }

    /// One flow card: name/id, counts, chain or problem, source file. Clicking
    /// or Enter/Space selects the card and emits `OpenFlow`; there is no edit
    /// or save affordance.
    fn render_flow_card(&self, key: &str, flow: &FlowView, cx: &mut Context<Self>) -> AnyElement {
        let base = format!("flow-repo-card-{key}");
        let name_selector = format!("{base}-name");
        let meta_selector = format!("{base}-meta");
        let chain_selector = format!("{base}-chain");
        let problem_selector = format!("{base}-problem");
        let file_selector = format!("{base}-file");
        let label = flow.label();
        let file = relative_flow_path(&flow.path);
        let valid = flow.is_valid();
        let meta = format!(
            "{} · {}",
            plural(flow.steps, "step"),
            plural(flow.gates, "gate")
        );
        let problem = flow.problem.as_deref().map(one_line);
        let chain = if valid {
            flow.graph
                .as_ref()
                .map(|graph| {
                    graph
                        .steps
                        .iter()
                        .map(|step| step.id.clone())
                        .collect::<Vec<_>>()
                        .join(" → ")
                })
                .unwrap_or_default()
        } else {
            String::new()
        };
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
            .gap(px(6.))
            .w_full()
            .min_w_0()
            .p(px(theme::scaled(14.)))
            .rounded(px(theme::scaled(10.)))
            .border_1()
            .border_color(if selected {
                theme::accent()
            } else {
                theme::hairline()
            })
            .bg(if selected {
                theme::raised()
            } else {
                theme::panel()
            })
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
        let name_id = name_selector.clone();
        card = card.child(
            div()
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
                        .id(SharedString::from(name_selector))
                        .debug_selector(move || name_id.clone())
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
                )
                .child(
                    div()
                        .id(SharedString::from(file_selector.clone()))
                        .debug_selector(move || file_selector.clone())
                        .role(Role::Group)
                        .aria_label(file.clone())
                        .test_support()
                        .flex_shrink_0()
                        .font_family(theme::code_font())
                        .text_size(px(theme::font_micro()))
                        .text_color(theme::text_muted())
                        .child(file),
                ),
        );
        if valid {
            let meta_id = meta_selector.clone();
            card = card.child(
                div()
                    .id(SharedString::from(meta_selector))
                    .debug_selector(move || meta_id.clone())
                    .role(Role::Group)
                    .aria_label(meta.clone())
                    .test_support()
                    .text_size(px(theme::font_sub()))
                    .text_color(theme::text_dim())
                    .child(meta.clone()),
            );
            let chain_text = if chain.is_empty() {
                "No steps declared.".to_owned()
            } else {
                chain
            };
            let chain_id = chain_selector.clone();
            card = card.child(
                div()
                    .id(SharedString::from(chain_selector))
                    .debug_selector(move || chain_id.clone())
                    .role(Role::Group)
                    .aria_label(chain_text.clone())
                    .test_support()
                    .whitespace_normal()
                    .text_size(px(theme::font_sub()))
                    .text_color(theme::text_dim())
                    .child(chain_text),
            );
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
                    .line_height(relative(1.35))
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
            return root.child(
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
        let facts = self.render_facts(repo);
        let flows = self.render_flows(repo, cx);
        root.child(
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
                .gap(px(14.))
                .child(facts)
                .child(flows),
        )
    }
}

// ---- facts strip -----------------------------------------------------------

/// The quiet state before a reading exists (the view normally requests one at
/// construction).
fn facts_idle() -> AnyElement {
    div()
        .id("flow-repo-flows-facts-idle")
        .debug_selector(|| "flow-repo-flows-facts-idle".into())
        .role(Role::Status)
        .aria_label("Repository details have not been loaded.")
        .test_support()
        .text_size(px(theme::font_sub()))
        .text_color(theme::text_dim())
        .child("Repository details have not been loaded.")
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
        .gap(px(8.))
        .text_size(px(theme::font_sub()))
        .text_color(theme::text_dim())
        .child(format!("Reading repository details from {display}…"))
        .into_any_element()
}

/// The honest failure state. The flow cards and New flow never depend on it.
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
        .rounded(px(6.))
        .bg(theme::well())
        .border_1()
        .border_color(theme::hairline())
        .px(px(10.))
        .py(px(8.))
        .text_size(px(theme::font_sub()))
        .line_height(relative(1.35))
        .child(
            div()
                .font_weight(FontWeight::MEDIUM)
                .text_color(theme::DANGER)
                .child(summary),
        )
        .child(
            div()
                .text_color(theme::text_dim())
                .child(message.to_owned()),
        )
        .child(
            div()
                .text_color(theme::text_muted())
                .child("The flow list and New flow do not wait for repository details."),
        )
        .into_any_element()
}

/// The ready reading: git facts for a checkout, only the real file facts and
/// the same non-git note as the Add page for a plain folder, and the README
/// either compact (with flows) or expanded (without).
fn facts_ready(facts: &RepoFacts, expanded: bool) -> AnyElement {
    let compact = !expanded;
    let mut panel = div()
        .debug_selector(|| "flow-repo-flows-facts-ready".into())
        .flex()
        .flex_col()
        .gap(px(10.))
        .min_w_0();
    if let Some(note) = facts_note(facts) {
        panel = panel.child(facts_banner(&note));
    }
    let mut rows = div().flex().flex_wrap().gap(px(12.)).w_full().min_w_0();
    if facts.is_git {
        if let Some(root) = &facts.root
            && root != &facts.path
        {
            rows = rows.child(fact_cell(
                "root",
                "Git root",
                store::display_path(root),
                compact,
            ));
        }
        rows = rows
            .child(fact_cell(
                "branch",
                "Branch",
                branch_words(&facts.branch),
                compact,
            ))
            .child(fact_cell(
                "tree",
                "Working tree",
                working_tree_words(facts.working_tree),
                compact,
            ))
            .child(fact_cell("sync", "Sync", sync_words(facts.sync), compact))
            .child(fact_cell(
                "remote",
                "Remote / owner",
                remote_words(facts.origin.as_ref()),
                compact,
            ))
            .child(fact_cell(
                "language",
                "Language / build",
                language_build_words(facts.language_build.as_ref()),
                compact,
            ))
            .child(fact_cell(
                "commit",
                "Last commit",
                last_commit_words(facts.last_commit.as_ref()),
                compact,
            ));
    } else {
        // A non-git folder has no branch, tree, sync, remote or commit to
        // report. Its root manifest and README are still real files.
        rows = rows.child(fact_cell(
            "language",
            "Language / build",
            language_build_words(facts.language_build.as_ref()),
            compact,
        ));
    }
    panel
        .child(rows)
        .child(render_readme(&facts.readme, expanded))
        .into_any_element()
}

/// The non-git note banner inside the facts strip.
fn facts_banner(note: &str) -> AnyElement {
    div()
        .id("flow-repo-flows-non-git")
        .debug_selector(|| "flow-repo-flows-non-git".into())
        .role(Role::Status)
        .aria_label(note.to_owned())
        .test_support()
        .flex()
        .items_start()
        .gap(px(8.))
        .rounded(px(6.))
        .bg(theme::well())
        .border_1()
        .border_color(theme::hairline())
        .px(px(10.))
        .py(px(8.))
        .text_size(px(theme::font_sub()))
        .line_height(relative(1.35))
        .text_color(theme::text_dim())
        .child(icon(
            "icons/icon-info.svg",
            px(theme::icon_tiny()),
            theme::text_muted(),
        ))
        .child(div().flex_1().min_w_0().child(note.to_owned()))
        .into_any_element()
}

/// One labelled fact in the strip, with the full value available as a tooltip
/// when the row truncates it.
fn fact_cell(key: &'static str, label: &'static str, value: String, compact: bool) -> AnyElement {
    let selector = format!("flow-repo-flows-fact-{key}");
    let value_selector = format!("{selector}-value");
    let aria_label = format!("{label}: {value}");
    let tooltip = value.clone();
    let max_width = if compact { 240. } else { 420. };
    div()
        .id(SharedString::from(selector.clone()))
        .debug_selector(move || selector.clone())
        .role(Role::Group)
        .aria_label(aria_label)
        .test_support()
        .flex()
        .flex_col()
        .gap(px(2.))
        .min_w(px(theme::scaled(120.)))
        .max_w(px(theme::scaled(max_width)))
        .child(
            div()
                .text_size(px(theme::font_label()))
                .text_color(theme::text_muted())
                .child(label),
        )
        .child(
            div()
                .id(SharedString::from(value_selector))
                .min_w_0()
                .truncate()
                .text_size(px(theme::font_sub()))
                .text_color(theme::text_dim())
                .tooltip(tooltip_text(tooltip))
                .child(value),
        )
        .into_any_element()
}

/// The README block: the whole text when the repository has no flows (the
/// expanded strip), a bounded excerpt otherwise, and honest missing/unavailable
/// wording. Its content comes only from the ready facts reading.
fn render_readme(readme: &Readme, expanded: bool) -> AnyElement {
    let mut block = div()
        .id("flow-repo-flows-readme")
        .debug_selector(|| "flow-repo-flows-readme".into())
        .flex()
        .flex_col()
        .gap(px(4.))
        .min_w_0()
        .child(
            div()
                .text_size(px(theme::font_label()))
                .text_color(theme::text_muted())
                .child("README"),
        );
    match readme {
        Readme::Missing => {
            let text = "No README found at the repository root.";
            block = block.child(
                div()
                    .id("flow-repo-flows-readme-missing")
                    .debug_selector(|| "flow-repo-flows-readme-missing".into())
                    .role(Role::Status)
                    .aria_label(text)
                    .test_support()
                    .text_size(px(theme::font_sub()))
                    .text_color(theme::text_dim())
                    .child(text),
            );
        }
        Readme::Ready { path, text } => {
            let file_name = store::display_path(path);
            if text.trim().is_empty() {
                let words = format!("{file_name} is empty.");
                block = block.child(
                    div()
                        .id("flow-repo-flows-readme-empty")
                        .debug_selector(|| "flow-repo-flows-readme-empty".into())
                        .role(Role::Status)
                        .aria_label(words.clone())
                        .test_support()
                        .text_size(px(theme::font_sub()))
                        .text_color(theme::text_dim())
                        .child(words),
                );
            } else {
                block = block
                    .child(
                        div()
                            .id("flow-repo-flows-readme-path")
                            .debug_selector(|| "flow-repo-flows-readme-path".into())
                            .role(Role::Group)
                            .aria_label(format!("README file: {file_name}"))
                            .test_support()
                            .font_family(theme::code_font())
                            .text_size(px(theme::font_mono_meta()))
                            .text_color(theme::text_muted())
                            .child(file_name.clone()),
                    )
                    .child(if expanded {
                        full_readme(text)
                    } else {
                        excerpt_readme(text, &file_name)
                    });
            }
        }
        Readme::Unavailable { path, problem } => {
            let words = readme_problem_text(path, problem);
            block = block.child(
                div()
                    .id("flow-repo-flows-readme-unavailable")
                    .debug_selector(|| "flow-repo-flows-readme-unavailable".into())
                    .role(Role::Status)
                    .aria_label(words.clone())
                    .test_support()
                    .whitespace_normal()
                    .text_size(px(theme::font_sub()))
                    .line_height(relative(1.35))
                    .text_color(theme::text_dim())
                    .child(words),
            );
        }
    }
    block.into_any_element()
}

/// The expanded README: the whole text from the bounded facts reading.
fn full_readme(text: &str) -> AnyElement {
    div()
        .id("flow-repo-flows-readme-full")
        .debug_selector(|| "flow-repo-flows-readme-full".into())
        .role(Role::Group)
        .aria_label(text.to_owned())
        .test_support()
        .rounded(px(6.))
        .bg(theme::well())
        .border_1()
        .border_color(theme::hairline())
        .px(px(10.))
        .py(px(8.))
        .text_size(px(theme::font_sub()))
        .line_height(relative(1.4))
        .text_color(theme::text_dim())
        .whitespace_normal()
        .child(text.to_owned())
        .into_any_element()
}

/// The compact README: a bounded excerpt, saying so only when it really is
/// one.
fn excerpt_readme(text: &str, file_name: &str) -> AnyElement {
    let (excerpt, truncated) = readme_excerpt(text, COMPACT_README_LINES, COMPACT_README_CHARS);
    let mut block = div().flex().flex_col().gap(px(4.)).min_w_0().child(
        div()
            .id("flow-repo-flows-readme-excerpt")
            .debug_selector(|| "flow-repo-flows-readme-excerpt".into())
            .role(Role::Group)
            .aria_label(excerpt.clone())
            .test_support()
            .rounded(px(6.))
            .bg(theme::well())
            .border_1()
            .border_color(theme::hairline())
            .px(px(10.))
            .py(px(8.))
            .text_size(px(theme::font_sub()))
            .line_height(relative(1.4))
            .text_color(theme::text_dim())
            .whitespace_normal()
            .child(excerpt),
    );
    if truncated {
        block = block.child(
            div()
                .debug_selector(|| "flow-repo-flows-readme-excerpt-note".into())
                .text_size(px(theme::font_sub()))
                .text_color(theme::text_muted())
                .child(format!("Showing an excerpt of {file_name}.")),
        );
    }
    block.into_any_element()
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
        .line_height(relative(1.35))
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

/// The honest no-flow state. The composer above it is how the first flow is
/// added; the repository view never fabricates a card.
fn flows_empty() -> AnyElement {
    div()
        .id("flow-repo-flows-empty")
        .debug_selector(|| "flow-repo-flows-empty".into())
        .role(Role::Status)
        .aria_label("No flows yet. Describe the first flow above to add it.")
        .test_support()
        .flex()
        .flex_col()
        .gap(px(4.))
        .w_full()
        .min_w_0()
        .p(px(theme::scaled(14.)))
        .rounded(px(theme::scaled(10.)))
        .border_1()
        .border_color(theme::hairline())
        .bg(theme::panel())
        .child(
            div()
                .text_size(px(theme::font_sub()))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(theme::text())
                .child("No flows yet"),
        )
        .child(
            div()
                .text_size(px(theme::font_sub()))
                .text_color(theme::text_dim())
                .child("Describe the first flow above and add it to this repository."),
        )
        .into_any_element()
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

fn readme_problem_text(path: &Path, problem: &ReadmeProblem) -> String {
    let name = store::display_path(path);
    match problem {
        ReadmeProblem::NotUtf8 => {
            format!("{name} is not valid UTF-8, so its text cannot be shown.")
        }
        ReadmeProblem::TooLarge { bytes, limit } => format!(
            "{name} is {bytes} bytes, over the {limit}-byte limit, so its text is not shown."
        ),
        ReadmeProblem::Unreadable(reason) => format!("{name} could not be read: {reason}"),
    }
}

/// The first `max_lines` lines / `max_chars` characters of a README, and
/// whether anything was left out. A README that fits reports `false`, so the
/// strip only says "excerpt" when it really is one.
fn readme_excerpt(text: &str, max_lines: usize, max_chars: usize) -> (String, bool) {
    let mut out = String::new();
    for (lines_taken, line) in text.lines().enumerate() {
        if lines_taken >= max_lines {
            return (out, true);
        }
        let remaining = max_chars.saturating_sub(out.chars().count());
        if remaining == 0 {
            return (out, true);
        }
        if lines_taken > 0 {
            out.push('\n');
        }
        let line_chars = line.chars().count();
        if line_chars > remaining {
            out.extend(line.chars().take(remaining));
            return (out, true);
        }
        out.push_str(line);
    }
    (out, false)
}
