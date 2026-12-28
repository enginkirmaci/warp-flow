//! The inline **New flow** composer: the example workflow picker and its
//! read-only preview, the prompt, **Generate with Warp Agent**, the validated
//! draft card and **Add flow** / **Discard** / **Cancel**.
//!
//! The composer is one entity the repository flow view can embed above its
//! flow cards. It is a small state machine over an injected
//! [`crate::author_host::Authoring`] host — the UI never creates a door, never
//! starts the headless runtime itself and never reads or writes a flow file
//! directly:
//!
//! - [`ComposeState::Composing`]: the prompt field (empty by default, with a
//!   placeholder; never a fixture prefill), one muted sentence under it
//!   ([`COST_LINE`]) saying that Generate starts a Warp Agent session for a
//!   draft in a temporary copy of the repository and that nothing reaches
//!   `.flow/` before **Add flow**, an optional suggestion chip that is never
//!   the field's value, and the picker. **Generate with Warp Agent** requires a
//!   non-empty description (so an empty field leaves it disabled); an example
//!   selection alone never generates. Generate asks the injected host to
//!   [`Authoring::start`] with the target repository root, the description and
//!   [`FlowCompose::selected_author_example`] when an example is chosen; the
//!   host fills in the catalog defaults and the isolated draft checkout.
//! - [`ComposeState::Generating`]: the host's phase is polled on a spawned
//!   timer task off the render path, so a finished draft appears without user
//!   input. **Cancel** asks the host to cancel the job, closes the composer and
//!   invalidates every later result from that job.
//! - [`ComposeState::Error`]: a start refusal, a failed/cancelled snapshot, an
//!   artifact that does not validate, or an Add failure that left no draft.
//!   The error is inline, the prompt/example stay for an explicit retry, and
//!   the primary says **Generate again** so retry is the visible verb. There is
//!   no Add button without a validated draft.
//! - [`ComposeState::DraftReady`]: the draft card renders only facts derived
//!   from the validated [`warp_flow_core::author::Draft`] graph — flow name/id,
//!   steps/gates counts, compact step chain — plus the transient
//!   [`FlowCompose::based_on_label`] when this state has an example selected.
//!   No skill/template entry and no transcript prose are ever displayed as a
//!   flow. **Add flow** asks [`warp_flow_core::flows::create_flow`] to write the
//!   engine's legacy-first/named-slot rule at revision 1 off the UI thread;
//!   **Discard** returns to composing with the prompt and example retained.
//! - [`ComposeState::Adding`]: the create-if-absent write is in flight; the
//!   draft stays visible and Add/Discard are disabled. A collision, invalid
//!   name or disk error keeps the draft and shows the error inline.
//!
//! Leaving the repository ([`FlowCompose::set_snapshot`] for a different
//! current repository or [`FlowCompose::reset`]) cancels an active authoring
//! job, drops an unsaved draft and clears the prompt/selection. A refresh of
//! the same repository keeps the prompt, example, error and draft. A second
//! Generate is refused while a job or draft is active.
//!
//! # Task 13 functionality kept intact
//!
//! This entity also owns the example workflow selection:
//!
//! - the pure example data set, built from the scanned store
//!   ([`examples_from_snapshot`]) or from injected `(repo label, FlowView)`
//!   pairs ([`examples_from_pairs`]): valid flows only, every configured
//!   repository, the current repository first, each labelled `repo / flow`
//!   with its steps/gates meta. Broken flows, the built-in
//!   `warp-flow-example-flow` skill entry and anything that is not a scanned
//!   repository flow are never offered;
//! - the picker: an **Example flow** label above a full-width trigger
//!   showing `Choose an existing flow…` or `repo / flow`, opening a
//!   grouped inline menu (current repository first) with a **None** choice, a
//!   **View** link per row, closing on a click outside or Escape and
//!   reachable from the keyboard. A row click (or Enter/Space on the active
//!   row) selects that example directly, closes the menu and emits
//!   [`FlowComposeEvent::ExampleChanged`] without opening the preview;
//! - the preview: **View** opens the wide modal dialog whose header names
//!   `repo / flow` beside a flow-tile glyph and an icon-only Close X, and
//!   whose body is [`FlowDetail::new_preview`] — the shared read-only diagram,
//!   step inspector and Loops legend, never a second graph implementation.
//!   The footer carries the **Example flow** hint, **Close** and **Use as
//!   example** (or **Selected** when this example is already selected); the
//!   preview never edits or adds a flow and closes without changing the
//!   selection;
//! - keyboard: the focused trigger opens with Enter, Space or ArrowDown;
//!   Up/Down/Home/End move the active row through **None** and the examples,
//!   Enter/Space activates it (None clears, a flow row selects that example)
//!   and Escape closes the list. In the preview Escape is **Close** and Enter
//!   is **Use as example**; closing without Use leaves the selection alone;
//! - the transient selection: a row or **Use as example** selects the example
//!   and its `repo / flow` shows on the trigger; the draft card carries the
//!   transient `Based on repo / flow` tag from [`FlowCompose::based_on_label`].
//!   **None** clears it. Nothing named `based_on` is ever written to a flow
//!   file (this module writes no file at all).
//!
//! # How Task 15 embeds it
//!
//! The app wiring owns one `Arc<AuthorHost>` (created beside the run host) and
//! hands it to the view as the trait object
//! `Arc<dyn Authoring>`: `author_host.clone() as Arc<dyn Authoring>`. The
//! composer never constructs a host, a door or a companion:
//!
//! ```ignore
//! let compose = cx.new(|cx| {
//!     FlowCompose::from_snapshot(&snapshot, &repo.path, authoring.clone(), window, cx)
//! });
//! cx.subscribe(&compose, move |view, _, event: &FlowComposeEvent, cx| match event {
//!     FlowComposeEvent::Added { repo, .. } => view.refresh_flows(repo, cx),
//!     FlowComposeEvent::Closed => view.close_composer(cx),
//!     FlowComposeEvent::ExampleChanged(label) => view.mirror_example(label, cx),
//! })
//! .detach();
//! ```
//!
//! - [`FlowCompose::from_snapshot`] (and [`FlowCompose::new`]) take the
//!   injected `Arc<dyn Authoring>` and the window that owns the prompt field.
//!   [`FlowCompose::from_pairs`] is the injected-fixtures constructor.
//! - Call [`FlowCompose::set_snapshot`] on scan refreshes: the same repository
//!   keeps the prompt, selected example, error and draft; a different current
//!   repository cancels the job and resets the card, emitting
//!   [`FlowComposeEvent::ExampleChanged`] if a selection was cleared.
//! - Call [`FlowCompose::reset`] when leaving the repository/route or closing
//!   the composer: it cancels an active authoring job and drops the prompt,
//!   selection and unsaved draft.
//! - Call [`FlowCompose::focus_prompt`] when the card opens if the view wants
//!   the field focused; call [`FlowCompose::offer_suggested_prompt`] to offer
//!   the design's suggestion as a chip — never as field text — before that. The
//!   view owns the card's open/closed placement;
//!   **Cancel** emits [`FlowComposeEvent::Closed`], **Add flow** success emits
//!   [`FlowComposeEvent::Added`], and the view refreshes the repository flow
//!   list and closes the card in reaction. The preview is a window-level
//!   deferred overlay, so the composer may be embedded anywhere (Task 16
//!   routes the view).
//!
//! # Stable debug selectors
//!
//! - `flow-compose`, `flow-compose-title`
//! - `flow-compose-prompt`, `flow-compose-cost`, `flow-compose-generate`,
//!   `flow-compose-cancel`
//! - `flow-compose-suggestion`, `flow-compose-suggestion-dismiss`
//! - `flow-compose-error`, `flow-compose-progress`
//! - `flow-compose-notice` (an Add whose agent install was partial or failed)
//! - `flow-compose-draft`, `flow-compose-draft-name`,
//!   `flow-compose-draft-meta`, `flow-compose-draft-chain`,
//!   `flow-compose-draft-based-on`, `flow-compose-isolation`,
//!   `flow-compose-adding`,
//!   `flow-compose-add`, `flow-compose-discard`
//! - `flow-compose-example`, `flow-compose-example-label`,
//!   `flow-compose-example-trigger`
//! - `flow-compose-example-panel`, `flow-compose-example-list`,
//!   `flow-compose-example-none`, `flow-compose-example-empty`,
//!   `flow-compose-example-group-<index>`,
//!   `flow-compose-example-row-<key>`, `flow-compose-example-view-<key>`
//! - `flow-compose-preview`, `flow-compose-preview-backdrop`,
//!   `flow-compose-preview-icon`, `flow-compose-preview-title`,
//!   `flow-compose-preview-close`, `flow-compose-preview-body`,
//!   `flow-compose-preview-hint`, `flow-compose-preview-close-footer`,
//!   `flow-compose-preview-use`
//! - the preview body keeps Flow detail's own `flow-example-preview-*`
//!   selectors (`page`, `facts-strip`, `diagram`, `node-<step>`,
//!   `inspector`, `loops`, `step-title`, ...).
//!
//! The `<key>` of an example is a stable, selector-safe token built from the
//! repository label and the flow's identity; [`ComposeExample::key`] exposes
//! it. Its [`ComposeExample::id`] is the stable selection identity.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use gpui::prelude::*;
use gpui::{
    AnyElement, App, ClickEvent, Context, Entity, EventEmitter, FocusHandle, Focusable as _,
    FontWeight, IntoElement, KeyDownEvent, MouseButton, MouseDownEvent, Pixels, Render, Role,
    SharedString, Size, Window, anchored, deferred, div, point, px, relative,
};
use gpui_kit::TestSupportExt as _;
use gpui_kit::component::input::{InputEvent, Position, TextareaState};
use warpui_kit_core::A11y as _;
use warpui_kit_core::{controls, field, icon, shell};

use crate::author_host::{AuthorPhase, AuthorRequest, AuthorSnapshot, AuthorStartError, Authoring};
use crate::isolation_install;
use crate::store::{FlowView, Snapshot};
use crate::theme;
use crate::ui::flow_chain::render_chain;
use crate::ui::flow_detail::FlowDetail;
use crate::ui::plural;
use warp_flow_core::author::Draft;
use warp_flow_core::flows::{CreatedFlow, FlowRef, create_flow};
use warp_flow_core::graph::{StepKind, Workflow};
use warp_flow_core::isolation::{assign_flow_agent, create_flow_with_policy, propose_policy};

/// How often the composer polls the authoring host while a draft is being
/// generated. The poll is an in-memory snapshot read; it never touches the
/// filesystem, the door or a model. Exposed so a headless probe can advance the
/// test clock to the next poll.
pub const AUTHOR_POLL_INTERVAL: Duration = Duration::from_millis(50);

/// The prompt placeholder. It is a placeholder only, never a value: the field
/// starts empty and nothing here is ever sent unless the person types it.
pub const PROMPT_PLACEHOLDER: &str = "What should this flow do?";

/// The one sentence under the prompt saying what the primary does: it starts
/// a Warp Agent session for a draft in a temporary copy of the repository, and
/// nothing reaches `.flow/` before **Add flow**. It is the card's own copy, so
/// it never depends on a host, a selection or the state.
pub const COST_LINE: &str = "Asks Warp Agent for a draft in a temporary copy of this \
                             repository. Nothing is written to .flow/ until you press Add flow.";

/// The primary's verb while composing: with a description it starts a draft.
pub const GENERATE_LABEL: &str = "Generate with Warp Agent";

/// The primary's verb after a failed Generate: the same action, said as a
/// retry, so the person can tell "try again" from "this is broken".
pub const GENERATE_AGAIN_LABEL: &str = "Generate again";

/// The retry suffix a Generate failure ends with: the prompt and example the
/// person typed are still in the card.
const DRAFT_KEPT: &str = "Your draft is still here; try again.";

/// The suggestion chip's accessible name up to the text it inserts:
/// **Use suggestion: Add a docs flow …**.
const SUGGESTION_LABEL_PREFIX: &str = "Use suggestion:";

/// The suggestion chip's dismiss control. Its accessible name is the whole
/// group the person dismisses, so the verbose label is the honest one.
pub const SUGGESTION_DISMISS_LABEL: &str = "Dismiss the suggested prompt";

/// The collapsed picker text while no example is selected.
pub const PICKER_PLACEHOLDER: &str = "Choose an existing flow…";

/// The prompt field's height: the design's 78 px textarea rather than the
/// older, taller box.
const PROMPT_MIN_HEIGHT: f32 = 78.;

/// The inline example menu's height cap before it scrolls.
const PICKER_MENU_MAX_HEIGHT: f32 = 300.;

/// The example preview dialog's width and its shared detail body's height,
/// matching the design's wide dialog.
const PREVIEW_WIDTH: f32 = 920.;
const PREVIEW_BODY_HEIGHT: f32 = 540.;

/// The built-in skill example. It is never a selectable entry: it stays Warp
/// Agent's hidden fallback when no existing flow is chosen.
pub const BUILTIN_EXAMPLE_ID: &str = "warp-flow-example-flow";

/// The selector base of the picker.
pub const PICKER_PREFIX: &str = "flow-compose-example";

/// The selector base of the preview modal.
pub const PREVIEW_PREFIX: &str = "flow-compose-preview";

/// What the composer tells the repository view; the view routes nothing on
/// its own and owns the composer's open/closed placement.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FlowComposeEvent {
    /// The selected example changed: `Some("repo / flow")` after **Use as
    /// example**, `None` after **None** or [`FlowCompose::reset`]. The label
    /// is transient presentation state, never a flow-file field.
    ExampleChanged(Option<String>),
    /// **Add flow** wrote a new flow through the engine's
    /// [`warp_flow_core::flows::create_flow`]. The view refreshes the
    /// repository's flows and closes the composer; the transient prompt,
    /// example and draft have already been cleared. `repo` is the target
    /// repository root the write was made in, `flow` is the engine's slot
    /// identity ([`FlowRef::Legacy`] for the first flow of an empty
    /// repository, otherwise [`FlowRef::Named`]), `id` is the new flow's
    /// identity and `path` is the file the engine wrote (revision 1).
    Added {
        /// The target repository root the flow was added to.
        repo: PathBuf,
        /// The new flow's identity, equal to its `Workflow.name`.
        id: String,
        /// The engine's slot identity for the new flow.
        flow: FlowRef,
        /// The file the engine wrote.
        path: PathBuf,
    },
    /// **Cancel** (or a close action) closed the composer. Any active
    /// authoring job has already been cancelled and every late result from it
    /// will be ignored; the prompt, selection and draft have been cleared. The
    /// view hides the card.
    Closed,
}

/// The composer's explicit state machine; the card renders from this.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ComposeState {
    /// Editing the prompt and the example selection; **Generate** is the next
    /// transient state change.
    Composing,
    /// The authoring host is preparing its checkout or drafting; the poll task
    /// is watching for a terminal snapshot. **Cancel** is available.
    Generating,
    /// The last Generate/Add failed with no validated draft to keep; the
    /// prompt and example stay for an explicit Generate again.
    Error,
    /// A validated draft is shown with **Add flow** and **Discard**.
    DraftReady,
    /// The engine's create-if-absent write is in flight; the draft stays
    /// visible and Add/Discard are disabled.
    Adding,
}

impl ComposeState {
    /// The lowercase word the UI and tests read.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Composing => "composing",
            Self::Generating => "generating",
            Self::Error => "error",
            Self::DraftReady => "draft-ready",
            Self::Adding => "adding",
        }
    }

    /// Whether **Generate with Warp Agent** may start from this state (a
    /// non-empty description is checked separately).
    pub fn can_generate(self) -> bool {
        matches!(self, Self::Composing | Self::Error)
    }
}

/// One valid repository flow offered as an example.
///
/// Built only by [`examples_from_snapshot`] or [`examples_from_pairs`], so an
/// instance always names a valid scanned flow with a parsed graph. The flow's
/// TOML is never stored here, only derived from its validated graph when Task
/// 14 asks for it.
#[derive(Clone, Debug, PartialEq)]
pub struct ComposeExample {
    /// Stable selection identity, unique across the data set.
    id: String,
    /// Selector-safe token used in `flow-compose-example-*` selectors.
    key: String,
    /// The repository's display label (`RepoView::name`).
    repo: String,
    /// The flow summary exactly as the store scanned it.
    flow: FlowView,
}

impl ComposeExample {
    /// The stable selection identity.
    pub fn id(&self) -> &str {
        &self.id
    }

    /// The selector-safe key of this row.
    pub fn key(&self) -> &str {
        &self.key
    }

    /// The repository display label.
    pub fn repo(&self) -> &str {
        &self.repo
    }

    /// The flow summary.
    pub fn flow(&self) -> &FlowView {
        &self.flow
    }

    /// The flow's own label: its id, or the readable fallback for an
    /// unreadable file (never reached for a selectable example).
    pub fn flow_label(&self) -> String {
        self.flow.label()
    }

    /// The `repo / flow` label this example is known by everywhere: the
    /// picker summary, the preview header, the transient Based-on label and
    /// the draft.
    pub fn label(&self) -> String {
        format!("{} / {}", self.repo, self.flow.label())
    }

    /// The steps/gates meta shown under the flow name.
    pub fn meta(&self) -> String {
        format!(
            "{} · {}",
            plural(self.flow.steps, "step"),
            plural(self.flow.gates, "gate")
        )
    }

    /// The accessible row name: `repo / flow` and its steps/gates meta.
    pub fn accessible(&self) -> String {
        format!("{}, {}", self.label(), self.meta())
    }

    /// The example flow's source file in the store, for a caller that wants
    /// the exact bytes instead of the canonical TOML below.
    pub fn path(&self) -> &Path {
        &self.flow.path
    }

    /// The example in the authoring core's shape: the `repo / flow` label and
    /// the flow's TOML, rebuilt from the validated graph. Reference material
    /// for the prompt only; nothing is written. `None` only if the graph
    /// cannot be serialized (it was validated when scanned).
    pub fn author_example(&self) -> Option<warp_flow_core::author::ExampleFlow> {
        let graph = self.flow.graph.as_ref()?;
        let toml = graph.to_toml().ok()?;
        let flow = self.flow.id.clone().unwrap_or_else(|| graph.name.clone());
        Some(warp_flow_core::author::ExampleFlow::new(
            self.repo.clone(),
            flow,
            toml,
        ))
    }
}

/// Whether `flow` may appear as an example at all: a valid scanned flow, not
/// the built-in skill example. Broken flows are omitted and stay honestly
/// reported on their own repository/card.
fn is_selectable(flow: &FlowView) -> bool {
    if !flow.is_valid() {
        return false;
    }
    if flow.id.as_deref() == Some(BUILTIN_EXAMPLE_ID) {
        return false;
    }
    !flow
        .graph
        .as_ref()
        .is_some_and(|graph| graph.name == BUILTIN_EXAMPLE_ID)
}

/// Lowercase, ASCII, dash-joined token for a selector: `repo` + `flow`.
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

/// The example data set in group order: repositories as given (the caller
/// puts the current one first), each repository's flows in scan order, only
/// valid selectable flows, no empty group.
fn build_examples(
    groups: impl IntoIterator<Item = (String, Vec<FlowView>)>,
) -> Vec<ComposeExample> {
    let mut seen_ids = HashSet::new();
    let mut seen_keys = HashSet::new();
    let mut examples = Vec::new();
    for (repo, flows) in groups {
        for flow in flows {
            if !is_selectable(&flow) {
                continue;
            }
            let flow_label = flow.label();
            let base_id = format!("{}::{}", flow.path.display(), flow_label);
            let mut id = base_id.clone();
            let mut n = 2;
            while !seen_ids.insert(id.clone()) {
                id = format!("{base_id}::{n}");
                n += 1;
            }
            let base_key = format!("{}-{}", slug(&repo), slug(&flow_label));
            let mut key = base_key.clone();
            let mut n = 2;
            while !seen_keys.insert(key.clone()) {
                key = format!("{base_key}-{n}");
                n += 1;
            }
            examples.push(ComposeExample {
                id,
                key,
                repo: repo.clone(),
                flow,
            });
        }
    }
    examples
}

/// Build the example data set from the scanned store.
///
/// Every repository in `snapshot` contributes its valid flows, grouped in
/// snapshot order except that the repository whose configured path is
/// `current_repo` comes first. Flow order inside a repository is the store's
/// (legacy slot first, then named flows). Broken flows, the built-in
/// `warp-flow-example-flow` entry and repositories with nothing selectable are
/// omitted. Pass `None` to keep the snapshot order (the pure data-set view).
pub fn examples_from_snapshot(
    snapshot: &Snapshot,
    current_repo: Option<&Path>,
) -> Vec<ComposeExample> {
    let mut current = None;
    let mut others = Vec::new();
    for repo in &snapshot.repos {
        if current.is_none() && current_repo.is_some_and(|path| repo.path == path) {
            current = Some(repo);
        } else {
            others.push(repo);
        }
    }
    let ordered = current.into_iter().chain(others);
    build_examples(ordered.map(|repo| (repo.name.clone(), repo.flows.clone())))
}

/// Build the example data set from injected `(repo label, flow)` pairs, for a
/// component probe or a caller that already holds the flows.
///
/// Pairs are grouped by repository label in first-seen order and the group
/// whose label is `current_repo` is moved first; the flow order inside a group
/// is the pair order. The same validity, built-in and omission rules as
/// [`examples_from_snapshot`] apply.
pub fn examples_from_pairs(
    current_repo: &str,
    pairs: impl IntoIterator<Item = (String, FlowView)>,
) -> Vec<ComposeExample> {
    let mut groups: Vec<(String, Vec<FlowView>)> = Vec::new();
    for (repo, flow) in pairs {
        if let Some((_, flows)) = groups.iter_mut().find(|(name, _)| name == &repo) {
            flows.push(flow);
        } else {
            groups.push((repo, vec![flow]));
        }
    }
    if let Some(position) = groups.iter().position(|(name, _)| name == current_repo) {
        let group = groups.remove(position);
        groups.insert(0, group);
    }
    build_examples(groups)
}

/// The group structure the picker draws: repositories in data-set order,
/// examples in data-set order within each group.
fn grouped(examples: &[ComposeExample]) -> Vec<(String, Vec<&ComposeExample>)> {
    let mut groups: Vec<(String, Vec<&ComposeExample>)> = Vec::new();
    for example in examples {
        if let Some((_, items)) = groups
            .iter_mut()
            .find(|(repo, _)| repo.as_str() == example.repo())
        {
            items.push(example);
        } else {
            groups.push((example.repo().to_owned(), vec![example]));
        }
    }
    groups
}

/// The open preview: the example it shows and the shared read-only body.
struct PreviewState {
    example: ComposeExample,
    detail: Entity<FlowDetail>,
    /// A transient based-on label, when the previewed example carries one.
    /// Scanned repository flows have no persisted `based_on`, so this is
    /// `None` for every example the picker offers today; the footer then says
    /// "Example flow".
    based_on: Option<String>,
}

/// The inline composer: example picker/preview, prompt, draft and Add state.
///
/// Task 15 embeds it above the repository flow cards; see the module docs for
/// the embedding API and events.
pub struct FlowCompose {
    /// The current repository's display label.
    repo_name: String,
    /// The current repository's configured path: the target root for
    /// authoring and the engine's flow create path.
    repo_path: PathBuf,
    /// Every selectable example in group order (current repository first).
    examples: Vec<ComposeExample>,
    /// The selected example, kept as the snapshot taken at selection time so a
    /// scan refresh never resets it. `None` means "no example".
    selected: Option<ComposeExample>,
    /// Whether the grouped list is open.
    picker_open: bool,
    /// The keyboard-active row: 0 is **None**, 1.. are `examples[index - 1]`.
    active_row: usize,
    /// The open preview modal, if any.
    preview: Option<PreviewState>,
    /// Focus of the picker trigger: it keeps keyboard navigation while the
    /// list is open and regains focus when the preview closes.
    focus: FocusHandle,
    /// Focus of the preview modal while it is open.
    preview_focus: FocusHandle,
    /// The injected authoring host; the UI never creates a real one, a door or
    /// a companion.
    authoring: Arc<dyn Authoring>,
    /// The prompt field: the kit textarea state, empty until the person types.
    prompt: Entity<TextareaState>,
    /// Whether the suggested prompt is offered as a chip: set when a caller
    /// seeds one and cleared when the person uses or dismisses it. The chip is
    /// a suggestion, never the field's value; the field starts empty.
    suggestion: Option<String>,
    /// The explicit composer state.
    state: ComposeState,
    /// The last authoring phase the poll task adopted, for honest progress
    /// text while [`ComposeState::Generating`].
    author_phase: Option<AuthorPhase>,
    /// The validated draft, present only in [`ComposeState::DraftReady`] and
    /// while [`ComposeState::Adding`] writes it.
    draft: Option<Draft>,
    /// The inline error (start refusal, snapshot failure, invalid artifact or
    /// Add failure). Retained beside the prompt/example/draft for recovery.
    error: Option<String>,
    /// A notice after a successful Add whose agent install was partial or
    /// failed, or whose flow has no harness step to isolate. The flow is added
    /// either way.
    notice: Option<String>,
    /// Invalidates late authoring polls and late Add completions. It moves
    /// whenever a new job starts or the current one is cancelled, discarded,
    /// reset or left.
    operation: u64,
    /// Bumped when the prompt entity must be cleared; the render path applies
    /// the clear through a deferred update because reset/leave carry no
    /// window. [`FlowCompose::prompt_text`] reads an unapplied clear as empty.
    prompt_clear_epoch: u64,
    /// The last prompt-clear epoch applied to the input entity.
    prompt_cleared_epoch: u64,
}

impl FlowCompose {
    /// Build the composer for the repository at `repo_path` with an already
    /// ordered example data set (from [`examples_from_snapshot`] or
    /// [`examples_from_pairs`]), the injected authoring host and the window
    /// that owns the prompt field.
    pub fn new(
        repo_name: impl Into<String>,
        repo_path: impl Into<PathBuf>,
        examples: Vec<ComposeExample>,
        authoring: Arc<dyn Authoring>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let prompt = cx.new(|cx| {
            TextareaState::new(window, cx)
                .placeholder(PROMPT_PLACEHOLDER)
                .rows(3)
        });
        cx.subscribe(&prompt, |this, _, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change) {
                this.prompt_changed(cx);
            }
        })
        .detach();
        Self {
            repo_name: repo_name.into(),
            repo_path: repo_path.into(),
            examples,
            selected: None,
            picker_open: false,
            active_row: 0,
            preview: None,
            focus: cx.focus_handle(),
            preview_focus: cx.focus_handle(),
            authoring,
            prompt,
            suggestion: None,
            state: ComposeState::Composing,
            author_phase: None,
            draft: None,
            error: None,
            notice: None,
            operation: 0,
            prompt_clear_epoch: 0,
            prompt_cleared_epoch: 0,
        }
    }

    /// Build the composer for the repository at `current_repo`, taking its
    /// display label and its example data set from the scanned `snapshot`.
    ///
    /// `authoring` is the app's injected `Arc<dyn Authoring>` (the real
    /// `Arc<AuthorHost>` from the app wiring, or a fake in a probe).
    pub fn from_snapshot(
        snapshot: &Snapshot,
        current_repo: &Path,
        authoring: Arc<dyn Authoring>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let repo_name = snapshot
            .repo(current_repo)
            .map(|repo| repo.name.clone())
            .or_else(|| {
                current_repo
                    .file_name()
                    .map(|name| name.to_string_lossy().into_owned())
            })
            .unwrap_or_else(|| "repository".to_owned());
        let examples = examples_from_snapshot(snapshot, Some(current_repo));
        Self::new(
            repo_name,
            current_repo.to_path_buf(),
            examples,
            authoring,
            window,
            cx,
        )
    }

    /// Build from injected `(repo label, flow)` pairs, the minimal-host entry
    /// point. The current repository's group is ordered first.
    pub fn from_pairs(
        repo_name: &str,
        repo_path: impl Into<PathBuf>,
        pairs: impl IntoIterator<Item = (String, FlowView)>,
        authoring: Arc<dyn Authoring>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let examples = examples_from_pairs(repo_name, pairs);
        Self::new(
            repo_name.to_owned(),
            repo_path,
            examples,
            authoring,
            window,
            cx,
        )
    }

    /// The current repository's display label.
    pub fn repo_name(&self) -> &str {
        &self.repo_name
    }

    /// The current repository's configured path (the authoring target and
    /// flow-create root).
    pub fn repo_path(&self) -> &Path {
        &self.repo_path
    }

    /// The composer's explicit state.
    pub fn state(&self) -> ComposeState {
        self.state
    }

    /// The inline error, when the last action failed.
    pub fn error(&self) -> Option<&str> {
        self.error.as_deref()
    }

    /// The validated draft, when one is ready or being added.
    pub fn draft(&self) -> Option<&Draft> {
        self.draft.as_ref()
    }

    /// The authoring phase last adopted from the host, for progress.
    pub fn author_phase(&self) -> Option<AuthorPhase> {
        self.author_phase
    }

    /// Every selectable example, in group order (current repository first).
    pub fn examples(&self) -> &[ComposeExample] {
        &self.examples
    }

    /// The selected example, when one is chosen.
    pub fn selected_example(&self) -> Option<&ComposeExample> {
        self.selected.as_ref()
    }

    /// The selected example's `repo / flow` label, when one is chosen.
    pub fn selected_label(&self) -> Option<String> {
        self.selected.as_ref().map(ComposeExample::label)
    }

    /// The transient label shown on the picker and (Task 14) the draft card:
    /// `Based on repo / flow`, or `None` when no example is selected.
    pub fn based_on_label(&self) -> Option<String> {
        self.selected_label()
            .map(|label| format!("Based on {label}"))
    }

    /// The selected example in the authoring core's shape, for Task 14's
    /// **Generate with Warp Agent** call: `repo / flow` label and the
    /// example's TOML (reference only; nothing is written).
    pub fn selected_author_example(&self) -> Option<warp_flow_core::author::ExampleFlow> {
        self.selected.as_ref()?.author_example()
    }

    /// The typed description, or empty while a requested clear has not yet
    /// reached the input entity.
    pub fn prompt_text(&self, cx: &App) -> String {
        if self.prompt_clear_epoch != self.prompt_cleared_epoch {
            return String::new();
        }
        self.prompt.read(cx).value().to_string()
    }

    /// Replace the prompt programmatically (for a probe or a caller restoring
    /// a form); this is the same edit a typed change makes.
    pub fn set_prompt(
        &mut self,
        text: impl Into<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let text = text.into();
        self.prompt_cleared_epoch = self.prompt_clear_epoch;
        self.prompt
            .update(cx, |state, cx| state.set_value(text, window, cx));
        self.prompt_changed(cx);
    }

    /// Offer the design's suggested prompt as a chip when the repository view
    /// opens the composer: **Create an implement flow for &lt;repo&gt;.** for a
    /// repository with no flow yet, or **Add a docs flow based on &lt;flow&gt;,
    /// with no build gates.** when a flow is already there.
    ///
    /// The suggestion is never the field's value: the textarea stays empty, so
    /// the person sees what they chose to type, and **Generate** stays disabled
    /// until one click on the chip inserts the text. Only a caller that has
    /// something to suggest offers one; the composer never seeds itself.
    pub fn offer_suggested_prompt(&mut self, repo_name: &str, flow_name: Option<&str>) {
        self.suggestion = Some(suggested_prompt(repo_name, flow_name));
    }

    /// Insert the suggestion into the prompt as an ordinary edit (the same
    /// field update as [`FlowCompose::set_prompt`]) and close the chip: it has
    /// done its job, and a second click must not overwrite a typed prompt.
    fn use_suggestion(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(text) = self.suggestion.take() else {
            return;
        };
        self.set_prompt(text.clone(), window, cx);
        // `set_value` leaves a multi-line field's caret at 0..0; the inserted
        // suggestion is meant to be edited, so put the caret after its last
        // character and focus the field it went into.
        let end = Position::new(0, text.chars().count() as u32);
        self.focus_prompt(window, cx);
        self.prompt
            .update(cx, |state, cx| state.set_cursor_position(end, window, cx));
        cx.notify();
    }

    /// Dismiss the suggestion chip without touching the prompt.
    fn dismiss_suggestion(&mut self, cx: &mut Context<Self>) {
        if self.suggestion.take().is_some() {
            cx.notify();
        }
    }

    /// Offer an exact suggestion text as the chip (a caller that already built
    /// the sentence); [`FlowCompose::offer_suggested_prompt`] derives it from
    /// the repository and flow names. Only text, never a field value.
    pub fn offer_suggestion_text(&mut self, text: impl Into<String>) {
        self.suggestion = Some(text.into());
    }

    /// The suggested prompt on offer as a chip, when there is one.
    pub fn suggestion(&self) -> Option<&str> {
        self.suggestion.as_deref()
    }

    /// Put keyboard focus in the prompt field; the embedding view calls this
    /// when the composer card opens if it wants the field ready for typing.
    pub fn focus_prompt(&self, window: &mut Window, cx: &mut App) {
        let focus = self.prompt.read(cx).focus_handle(cx);
        window.focus(&focus, cx);
    }

    /// A typed prompt change: a stale error is cleared when it left no draft,
    /// and the card is marked dirty so **Generate** can arm.
    fn prompt_changed(&mut self, cx: &mut Context<Self>) {
        if self.state == ComposeState::Error && self.draft.is_none() {
            self.state = ComposeState::Composing;
            self.error = None;
        }
        cx.notify();
    }

    /// Ask for the prompt entity to be cleared. The entity update needs a
    /// window; `set_snapshot`/`reset` do not carry one, so the render path
    /// applies the pending clear through a deferred update and
    /// [`FlowCompose::prompt_text`] reads it as already empty.
    fn request_prompt_clear(&mut self) {
        self.prompt_clear_epoch = self.prompt_clear_epoch.wrapping_add(1);
    }

    /// Whether the grouped picker list is open.
    pub fn picker_open(&self) -> bool {
        self.picker_open
    }

    /// Whether the preview modal is open.
    pub fn preview_open(&self) -> bool {
        self.preview.is_some()
    }

    /// The `repo / flow` label of the previewed example, when the preview is
    /// open.
    pub fn preview_label(&self) -> Option<String> {
        self.preview.as_ref().map(|preview| preview.example.label())
    }

    /// The read-only preview body entity, when the preview is open. The caller
    /// usually renders it; a probe may read its selected step.
    pub fn preview_detail(&self) -> Option<Entity<FlowDetail>> {
        self.preview.as_ref().map(|preview| preview.detail.clone())
    }

    /// The step the preview's inspector currently shows, when the preview is
    /// open.
    pub fn preview_selected_step(&self, cx: &App) -> Option<String> {
        self.preview
            .as_ref()?
            .detail
            .read(cx)
            .selected_step()
            .map(str::to_owned)
    }

    /// Replace the example data set without touching the selection, the open
    /// preview or the picker (the scan-refresh seam). The selected example is
    /// kept as the snapshot taken when it was chosen.
    pub fn set_examples(&mut self, examples: Vec<ComposeExample>, cx: &mut Context<Self>) {
        self.examples = examples;
        if self.picker_open {
            self.active_row = self.active_row.min(self.examples.len());
        }
        cx.notify();
    }

    /// Refresh from the scanned store. The prompt, selection, error, draft,
    /// preview and open picker survive an unchanged repository; a different
    /// current repository is leaving the old one, so any active authoring job
    /// is cancelled and the prompt, selection, error and unsaved draft are
    /// cleared for the new one. A caller that wants the same repository's
    /// fresh data should call this on every scan.
    pub fn set_snapshot(
        &mut self,
        snapshot: &Snapshot,
        current_repo: &Path,
        cx: &mut Context<Self>,
    ) {
        let changed_repo = self.repo_path != current_repo;
        if changed_repo {
            self.clear_card_state(false, cx);
        }
        self.repo_path = current_repo.to_path_buf();
        if let Some(repo) = snapshot.repo(current_repo) {
            self.repo_name = repo.name.clone();
        } else if changed_repo {
            self.repo_name = current_repo
                .file_name()
                .map(|name| name.to_string_lossy().into_owned())
                .unwrap_or_else(|| "repository".to_owned());
        }
        let examples = examples_from_snapshot(snapshot, Some(current_repo));
        self.set_examples(examples, cx);
    }

    /// Drop the transient composer state when the repository view is left: an
    /// active authoring job is cancelled, a late result is ignored, and the
    /// prompt, selection, error, unsaved draft, preview and open picker are
    /// cleared. The example data set stays until the next
    /// [`FlowCompose::set_snapshot`]. A windowless call: the prompt entity is
    /// cleared on the next render.
    pub fn reset(&mut self, cx: &mut Context<Self>) {
        self.clear_card_state(false, cx);
    }

    /// **Generate with Warp Agent**: require a non-empty description and ask
    /// the injected host to start a draft for the current repository, the
    /// description and the selected example, if any. The host fills in the
    /// catalog defaults and the isolated checkout; this composer never touches
    /// the door, the filesystem or a model. A second Generate is refused while
    /// a draft is being generated or a validated draft exists.
    pub fn generate(&mut self, cx: &mut Context<Self>) {
        if !self.state.can_generate() {
            if self.state != ComposeState::Generating {
                self.error = Some(match self.state {
                    ComposeState::DraftReady => {
                        "a draft is already ready; add or discard it before generating another"
                            .to_owned()
                    }
                    ComposeState::Adding => {
                        "the current draft is being added to the repository; wait for it to \
                         finish"
                            .to_owned()
                    }
                    _ => "a draft is already being generated; wait for it to finish or cancel \
                          it before generating another"
                        .to_owned(),
                });
                cx.notify();
            }
            return;
        }
        let description = self.prompt_text(cx);
        let description = description.trim();
        if description.is_empty() {
            self.state = ComposeState::Error;
            self.error = Some(AuthorStartError::EmptyDescription.to_string());
            cx.notify();
            return;
        }
        let mut request = AuthorRequest::new(self.repo_path.clone(), description);
        if let Some(example) = self.selected_author_example() {
            request = request.with_example(example);
        }
        let operation = self.next_operation();
        match self.authoring.start(request) {
            Ok(()) => {
                self.state = ComposeState::Generating;
                self.author_phase = Some(AuthorPhase::Preparing);
                self.draft = None;
                self.error = None;
                self.notice = None;
                self.spawn_author_poll(operation, cx);
            }
            Err(error) => {
                self.state = ComposeState::Error;
                self.author_phase = None;
                self.draft = None;
                self.error = Some(format!("{error}. {DRAFT_KEPT}"));
            }
        }
        cx.notify();
    }

    /// **Cancel** / close: cancel an active authoring job, ignore every later
    /// result from it, clear the transient prompt/selection/draft and emit
    /// [`FlowComposeEvent::Closed`]. A write already in flight in
    /// [`ComposeState::Adding`] cannot be cancelled and is left to finish.
    pub fn cancel(&mut self, cx: &mut Context<Self>) {
        if self.state == ComposeState::Adding {
            return;
        }
        self.clear_card_state(true, cx);
    }

    /// **Discard**: drop the validated draft and its error, and return to
    /// composing with the prompt and selected example retained. Nothing is
    /// written to the repository.
    pub fn discard(&mut self, cx: &mut Context<Self>) {
        if self.state != ComposeState::DraftReady {
            return;
        }
        self.operation = self.operation.wrapping_add(1);
        self.draft = None;
        self.error = None;
        self.notice = None;
        self.author_phase = None;
        self.state = ComposeState::Composing;
        cx.notify();
    }

    /// **Add flow**: write the validated draft through the engine's
    /// create-if-absent [`warp_flow_core::flows::create_flow`] off the UI
    /// thread. The engine owns the legacy-first/named-slot rule, the reserved
    /// id rule and the creation revision (1). On success the transient state
    /// is cleared and [`FlowComposeEvent::Added`] is emitted; a collision,
    /// invalid name or disk error keeps the draft and shows the error inline.
    pub fn add_flow(&mut self, cx: &mut Context<Self>) {
        if self.state != ComposeState::DraftReady {
            return;
        }
        if let Some(problem) = self.draft.as_ref().and_then(draft_problem) {
            self.error = Some(format!("Add flow refused: {problem}"));
            cx.notify();
            return;
        }
        let Some(workflow) = self.draft.as_ref().map(|draft| draft.workflow.clone()) else {
            return;
        };
        let operation = self.next_operation();
        self.state = ComposeState::Adding;
        self.author_phase = None;
        self.error = None;
        self.notice = None;
        // A flow with harness steps gets its own agent: the auto-proposed
        // policy assigns every harness step, and the flow and its policy are
        // written together. **Add flow** is the final approval; a failed
        // install still adds the flow and leaves a notice.
        let (write_workflow, policy) = match propose_policy(&self.repo_path, &workflow) {
            Some(policy) => {
                let mut assigned = workflow;
                assign_flow_agent(&mut assigned, &policy);
                (assigned, Some(policy))
            }
            None => (workflow, None),
        };
        let repo = self.repo_path.clone();
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move {
                    match policy {
                        Some(policy) => {
                            let created = create_flow_with_policy(&repo, &write_workflow, &policy)?;
                            let outcome = isolation_install::install(&created.policy, &repo);
                            Ok((created.flow, outcome.warning))
                        }
                        None => {
                            let created = create_flow(&repo, &write_workflow)?;
                            Ok((created, None))
                        }
                    }
                })
                .await;
            let _ = this.update(cx, |this, cx| this.finish_add(operation, result, cx));
        })
        .detach();
        cx.notify();
    }

    /// Take the engine's Add result. A result from an operation the card no
    /// longer owns (a reset or repository leave while the write was in flight)
    /// is ignored; a failure keeps the draft for **Discard** or another
    /// **Add flow**.
    fn finish_add(
        &mut self,
        operation: u64,
        result: warp_flow_core::Result<(CreatedFlow, Option<String>)>,
        cx: &mut Context<Self>,
    ) {
        if self.operation != operation || self.state != ComposeState::Adding {
            return;
        }
        match result {
            Ok((created, warning)) => {
                let repo = self.repo_path.clone();
                self.operation = self.operation.wrapping_add(1);
                self.state = ComposeState::Composing;
                self.author_phase = None;
                self.draft = None;
                self.error = None;
                self.notice = warning;
                self.request_prompt_clear();
                let had_selection = self.selected.take().is_some();
                self.picker_open = false;
                self.preview = None;
                self.active_row = 0;
                if had_selection {
                    cx.emit(FlowComposeEvent::ExampleChanged(None));
                }
                cx.emit(FlowComposeEvent::Added {
                    repo,
                    id: created.id,
                    flow: created.source,
                    path: created.path,
                });
                cx.notify();
            }
            Err(error) => {
                self.state = ComposeState::DraftReady;
                self.error = Some(format!("Add flow failed: {error}"));
                cx.notify();
            }
        }
    }

    /// The operation token that invalidates late results.
    fn next_operation(&mut self) -> u64 {
        self.operation = self.operation.wrapping_add(1);
        self.operation
    }

    /// Cancel any active authoring job and clear every transient piece of the
    /// card. `close` additionally emits [`FlowComposeEvent::Closed`] (Cancel);
    /// a repository leave calls it without that event.
    fn clear_card_state(&mut self, close: bool, cx: &mut Context<Self>) {
        if self.state == ComposeState::Generating {
            // The host records the cancel and its worker interrupts, cleans up
            // and discards a late result. The epoch below makes this entity
            // ignore a result even if the host had already finished.
            let _ = self.authoring.cancel(&self.repo_path);
        }
        self.operation = self.operation.wrapping_add(1);
        self.state = ComposeState::Composing;
        self.author_phase = None;
        self.draft = None;
        self.error = None;
        self.notice = None;
        self.suggestion = None;
        self.request_prompt_clear();
        let had_selection = self.selected.take().is_some();
        self.picker_open = false;
        self.preview = None;
        self.active_row = 0;
        if had_selection {
            cx.emit(FlowComposeEvent::ExampleChanged(None));
        }
        if close {
            cx.emit(FlowComposeEvent::Closed);
        }
        cx.notify();
    }

    /// Poll the injected host on a spawned timer task until a terminal phase
    /// arrives or the operation is invalidated. The poll reads the host's
    /// in-memory snapshot only; no filesystem or door work happens here.
    fn spawn_author_poll(&self, operation: u64, cx: &mut Context<Self>) {
        let authoring = Arc::clone(&self.authoring);
        let repo = self.repo_path.clone();
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor().timer(AUTHOR_POLL_INTERVAL).await;
                let keep = this.update(cx, |this, cx| {
                    if this.operation != operation || this.state != ComposeState::Generating {
                        return false;
                    }
                    match authoring.snapshot(&repo) {
                        Some(snapshot) => this.adopt_author_snapshot(snapshot, cx),
                        None => true,
                    }
                });
                if !keep.unwrap_or(false) {
                    break;
                }
            }
        })
        .detach();
    }

    /// Adopt one host snapshot. Returns whether the poll should keep running.
    fn adopt_author_snapshot(&mut self, snapshot: AuthorSnapshot, cx: &mut Context<Self>) -> bool {
        match snapshot.phase {
            AuthorPhase::Preparing | AuthorPhase::Generating | AuthorPhase::Cancelling => {
                if self.author_phase != Some(snapshot.phase) {
                    self.author_phase = Some(snapshot.phase);
                    cx.notify();
                }
                true
            }
            AuthorPhase::Done => {
                self.author_phase = Some(AuthorPhase::Done);
                match snapshot.draft {
                    Some(draft) => match draft_problem(&draft) {
                        None => {
                            self.draft = Some(draft);
                            self.error = None;
                            self.state = ComposeState::DraftReady;
                        }
                        Some(problem) => {
                            self.draft = None;
                            self.state = ComposeState::Error;
                            self.error = Some(format!(
                                "Warp Agent returned a draft that cannot be added: {problem}. {DRAFT_KEPT}"
                            ));
                        }
                    },
                    None => {
                        self.draft = None;
                        self.state = ComposeState::Error;
                        self.error = Some(format!(
                            "Warp Agent finished without a validated flow draft; no draft was \
                             kept. {DRAFT_KEPT}"
                        ));
                    }
                }
                cx.notify();
                false
            }
            AuthorPhase::Failed | AuthorPhase::Cancelled => {
                self.author_phase = Some(snapshot.phase);
                self.draft = None;
                self.state = ComposeState::Error;
                self.error = Some(snapshot_error(&snapshot));
                cx.notify();
                false
            }
        }
    }

    /// The honest progress line while generating.
    fn progress_text(&self) -> String {
        match self.author_phase {
            Some(AuthorPhase::Preparing) => "Preparing an isolated draft checkout…".to_owned(),
            Some(AuthorPhase::Cancelling) => "Cancelling the draft…".to_owned(),
            _ => "Warp Agent is drafting the flow…".to_owned(),
        }
    }

    /// The row index of the current selection in the open list (0 is None).
    fn selection_row(&self) -> usize {
        self.selected
            .as_ref()
            .and_then(|selected| {
                self.examples
                    .iter()
                    .position(|example| example.id() == selected.id())
                    .map(|index| index + 1)
            })
            .unwrap_or(0)
    }

    fn open_picker(&mut self, cx: &mut Context<Self>) {
        if self.picker_open {
            return;
        }
        self.picker_open = true;
        self.active_row = self.selection_row();
        cx.notify();
    }

    fn close_picker(&mut self, cx: &mut Context<Self>) {
        if !self.picker_open {
            return;
        }
        self.picker_open = false;
        cx.notify();
    }

    /// Choose **None**: close the picker, clear the selected example and move
    /// focus back to the trigger. Emits only when a selection was cleared.
    fn clear_selection(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.picker_open = false;
        let had = self.selected.take().is_some();
        window.focus(&self.focus, cx);
        if had {
            cx.emit(FlowComposeEvent::ExampleChanged(None));
        }
        cx.notify();
    }

    /// Choose one example directly from its picker row (or the keyboard-active
    /// row): close the menu, keep focus on the trigger and emit
    /// [`FlowComposeEvent::ExampleChanged`] only when the selection actually
    /// changed. This is the plain **select** path; it never opens the preview.
    fn select_example_by_key(&mut self, key: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(example) = self
            .examples
            .iter()
            .find(|example| example.key() == key)
            .cloned()
        else {
            return;
        };
        let changed = self
            .selected
            .as_ref()
            .is_none_or(|selected| selected.id() != example.id());
        let label = example.label();
        self.selected = Some(example);
        self.picker_open = false;
        window.focus(&self.focus, cx);
        if changed {
            cx.emit(FlowComposeEvent::ExampleChanged(Some(label)));
        }
        cx.notify();
    }

    /// Open the preview for the example with `key`, if the data set still has
    /// it. The picker closes; the preview body is the shared read-only Flow
    /// detail entity in its preview mode.
    fn open_preview_by_key(&mut self, key: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(example) = self
            .examples
            .iter()
            .find(|example| example.key() == key)
            .cloned()
        else {
            return;
        };
        let detail =
            cx.new(|_| FlowDetail::new_preview(example.repo.clone(), example.flow.clone()));
        self.preview = Some(PreviewState {
            example,
            detail,
            based_on: None,
        });
        self.picker_open = false;
        window.focus(&self.preview_focus, cx);
        cx.notify();
    }

    /// Close the preview without choosing it: the existing selection is left
    /// exactly as it was, and focus returns to the picker trigger.
    fn close_preview(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.preview.take().is_none() {
            return;
        }
        window.focus(&self.focus, cx);
        cx.notify();
    }

    /// **Use as example**: select the previewed flow, close the preview and
    /// expose `Based on repo / flow`.
    fn use_preview_example(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(preview) = self.preview.take() else {
            return;
        };
        let changed = self
            .selected
            .as_ref()
            .is_none_or(|selected| selected.id() != preview.example.id());
        let label = preview.example.label();
        self.selected = Some(preview.example);
        self.picker_open = false;
        window.focus(&self.focus, cx);
        if changed {
            cx.emit(FlowComposeEvent::ExampleChanged(Some(label)));
        }
        cx.notify();
    }

    /// Activate the keyboard-active row: **None** clears the example, a flow
    /// row selects that example directly (the preview stays behind its own
    /// **View** affordance).
    fn activate_active_row(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.active_row == 0 {
            self.clear_selection(window, cx);
            return;
        }
        let index = self.active_row - 1;
        let Some(key) = self
            .examples
            .get(index)
            .map(|example| example.key().to_owned())
        else {
            return;
        };
        self.select_example_by_key(&key, window, cx);
    }

    /// The trigger's keys: Enter/Space/ArrowDown open the list (or activate
    /// the active row while it is open), Up/Down/Home/End move through None and
    /// the examples, Escape closes the list.
    fn picker_key(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        match event.keystroke.key.as_str() {
            "escape" => {
                if self.picker_open {
                    cx.stop_propagation();
                    self.close_picker(cx);
                }
            }
            "down" | "up" | "home" | "end" => {
                cx.stop_propagation();
                if !self.picker_open {
                    self.open_picker(cx);
                    return;
                }
                let count = self.examples.len() + 1;
                let current = self.active_row.min(count - 1);
                self.active_row = match event.keystroke.key.as_str() {
                    "down" => (current + 1) % count,
                    "up" => (current + count - 1) % count,
                    "home" => 0,
                    _ => count - 1,
                };
                cx.notify();
            }
            "enter" | "space" | " " => {
                cx.stop_propagation();
                if self.picker_open {
                    self.activate_active_row(window, cx);
                } else {
                    self.open_picker(cx);
                }
            }
            _ => {}
        }
    }

    /// The preview modal's keys: Escape closes without Use; Enter chooses
    /// **Use as example**. Both are the panel's own default actions, so the
    /// read-only preview is reachable without a pointer.
    fn preview_key(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        match event.keystroke.key.as_str() {
            "escape" => {
                cx.stop_propagation();
                self.close_preview(window, cx);
            }
            "enter" => {
                cx.stop_propagation();
                self.use_preview_example(window, cx);
            }
            _ => {}
        }
    }

    /// The picker row: a radio/check, the flow glyph, the flow name with its
    /// steps/gates meta, and a trailing **View** link that opens the preview.
    /// Selecting the row itself chooses the example directly; it is also
    /// reachable with the trigger's keyboard-active row.
    fn render_example_row(
        &self,
        example: &ComposeExample,
        active: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let key = example.key().to_owned();
        let label = example.label();
        let accessible = format!("Select {label}, {}", example.meta());
        let row_selector = format!("{PICKER_PREFIX}-row-{}", example.key());
        let view_selector = format!("{PICKER_PREFIX}-view-{}", example.key());
        let selected = self
            .selected
            .as_ref()
            .is_some_and(|selected| selected.id() == example.id());
        let meta = example.meta();
        let flow_label = example.flow_label();
        let select_key = key.clone();
        let view_key = key.clone();
        let view_key_down = key.clone();
        let option = div()
            .id(SharedString::from(row_selector.clone()))
            .debug_selector(move || row_selector.clone())
            .role(Role::Button)
            .aria_label(accessible)
            .test_support()
            .occlude()
            .cursor_pointer()
            .flex_1()
            .min_w_0()
            .flex()
            .items_center()
            .gap(px(8.))
            .min_h(px(theme::scaled(32.)))
            .px(px(8.))
            .rounded(px(6.))
            .when(active || selected, |row| row.bg(theme::raised()))
            .hover(|style| style.bg(theme::raised()))
            .on_click(cx.listener(move |this, _, window, cx| {
                cx.stop_propagation();
                this.select_example_by_key(&select_key, window, cx);
            }))
            .child(radio_slot(selected))
            .child(icon(
                "icons/icon-flow.svg",
                px(theme::icon_tiny()),
                theme::accent_ink(),
            ))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_row()
                    .items_baseline()
                    .gap(px(7.))
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .text_size(px(theme::font_label()))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(theme::text())
                            .child(flow_label),
                    )
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .text_size(px(theme::font_micro()))
                            .text_color(theme::text_muted())
                            .child(meta),
                    ),
            );
        let view_aria = format!("View {label}");
        let view = div()
            .id(SharedString::from(view_selector.clone()))
            .debug_selector(move || view_selector.clone())
            .role(Role::Button)
            .aria_label(view_aria)
            .test_support()
            .occlude()
            .cursor_pointer()
            .tab_index(0)
            .flex_shrink_0()
            .h(px(theme::scaled(26.)))
            .px(px(theme::scaled(6.)))
            .flex()
            .items_center()
            .gap(px(4.))
            .rounded(px(4.))
            .text_size(px(theme::font_micro()))
            .text_color(theme::text_dim())
            .hover(|style| style.bg(theme::panel()).text_color(theme::text()))
            .focus_visible(|style| style.bg(theme::panel()).text_color(theme::text()))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .on_click(cx.listener(move |this, _, window, cx| {
                cx.stop_propagation();
                this.open_preview_by_key(&view_key, window, cx);
            }))
            .on_key_down(cx.listener(move |this, event: &KeyDownEvent, window, cx| {
                if matches!(event.keystroke.key.as_str(), "enter" | "space" | " ") {
                    cx.stop_propagation();
                    this.open_preview_by_key(&view_key_down, window, cx);
                }
            }))
            .child(icon(
                "icons/icon-flow.svg",
                px(theme::scaled(12.)),
                theme::text_muted(),
            ))
            .child("View");
        div()
            .flex()
            .items_center()
            .gap(px(2.))
            .w_full()
            .min_w_0()
            .pr(px(4.))
            .pb(px(4.))
            .child(option)
            .child(view)
            .into_any_element()
    }

    /// The **None** row: clears the selected example.
    fn render_none_row(&self, active: bool, cx: &mut Context<Self>) -> AnyElement {
        let selector = format!("{PICKER_PREFIX}-none");
        let selected = self.selected.is_none();
        div()
            .id(SharedString::from(selector.clone()))
            .debug_selector(move || selector.clone())
            .role(Role::Button)
            .aria_label("None — use no example flow")
            .test_support()
            .occlude()
            .cursor_pointer()
            .flex()
            .items_center()
            .gap(px(8.))
            .min_h(px(theme::scaled(32.)))
            .w_full()
            .px(px(8.))
            .rounded(px(6.))
            .when(active || selected, |row| row.bg(theme::raised()))
            .hover(|style| style.bg(theme::raised()))
            .on_click(cx.listener(|this, _, window, cx| {
                this.clear_selection(window, cx);
            }))
            .child(radio_slot(selected))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_size(px(theme::font_label()))
                    .text_color(theme::text_dim())
                    .child("None"),
            )
            .into_any_element()
    }

    /// The grouped list card inline under the trigger: a recessed, bordered
    /// well that scrolls once it reaches its height cap. It has no floating
    /// shadow or separate anchor: it is part of the composer's own flow, so
    /// the actions and draft below it move down while it is open.
    fn render_panel(&self, cx: &mut Context<Self>) -> AnyElement {
        let panel_selector = format!("{PICKER_PREFIX}-panel");
        let list_selector = format!("{PICKER_PREFIX}-list");
        let mut card = div()
            .id(SharedString::from(panel_selector.clone()))
            .debug_selector(move || panel_selector.clone())
            .role(Role::Menu)
            .aria_label("Existing flows")
            .test_support()
            .flex()
            .flex_col()
            .w_full()
            .min_w_0()
            .max_h(px(theme::scaled(PICKER_MENU_MAX_HEIGHT)))
            .overflow_y_scroll()
            .rounded(px(6.))
            .border_1()
            .border_color(theme::hairline())
            .bg(theme::well())
            .occlude()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation());

        let mut list = div()
            .id(SharedString::from(list_selector.clone()))
            .debug_selector(move || list_selector.clone())
            .flex()
            .flex_col()
            .w_full()
            .min_w_0()
            .child(
                div()
                    .flex()
                    .flex_col()
                    .pr(px(4.))
                    .pb(px(4.))
                    .child(self.render_none_row(self.active_row == 0, cx)),
            );
        if self.examples.is_empty() {
            let empty_selector = format!("{PICKER_PREFIX}-empty");
            list = list.child(
                div()
                    .id(SharedString::from(empty_selector.clone()))
                    .debug_selector(move || empty_selector.clone())
                    .role(Role::Status)
                    .aria_label("No existing flows are available as examples.")
                    .test_support()
                    .px(px(10.))
                    .py(px(10.))
                    .text_size(px(theme::font_sub()))
                    .text_color(theme::text_muted())
                    .whitespace_normal()
                    .child("No existing flows are available as examples."),
            );
        } else {
            for (index, (repo, items)) in grouped(&self.examples).into_iter().enumerate() {
                let group_selector = format!("{PICKER_PREFIX}-group-{index}");
                let repo_label = repo.clone();
                let heading = div()
                    .id(SharedString::from(group_selector.clone()))
                    .debug_selector(move || group_selector.clone())
                    .role(Role::Heading)
                    .aria_label(repo_label.clone())
                    .test_support()
                    .flex()
                    .items_center()
                    .gap(px(5.))
                    .px(px(9.))
                    .pt(px(7.))
                    .pb(px(3.))
                    .text_size(px(theme::font_micro()))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(theme::text_muted())
                    .child(icon(
                        "icons/icon-folder.svg",
                        px(theme::scaled(12.)),
                        theme::text_muted(),
                    ))
                    .child(repo_label);
                let mut group = div()
                    .flex()
                    .flex_col()
                    .w_full()
                    .min_w_0()
                    .border_t_1()
                    .border_color(theme::border_light())
                    .child(heading);
                for example in items {
                    let row = index_of_row(&self.examples, example);
                    group =
                        group.child(self.render_example_row(example, self.active_row == row, cx));
                }
                list = list.child(group);
            }
        }
        card = card.child(list);
        card.into_any_element()
    }

    /// The **Example flow** label, the full-width trigger with its flow
    /// glyph and chevron, and the inline menu directly under it.
    fn render_picker(&self, window: &Window, cx: &mut Context<Self>) -> AnyElement {
        let selected_label = self.selected_label();
        let display = selected_label
            .clone()
            .unwrap_or_else(|| PICKER_PLACEHOLDER.to_owned());
        let open = self.picker_open;
        let focus = self.focus.clone();
        let trigger_selector = format!("{PICKER_PREFIX}-trigger");
        let trigger = field::boxed(
            SharedString::from(trigger_selector.clone()),
            &focus,
            window,
            shell::field_height(),
        )
        .test_support()
        .cursor_pointer()
        .a11y_button(format!("Example flow: {display}"))
        .aria_expanded(open)
        .on_click(cx.listener(|this, _, _, cx| {
            if this.picker_open {
                this.close_picker(cx);
            } else {
                this.open_picker(cx);
            }
        }))
        .on_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
            this.picker_key(event, window, cx);
        }))
        .child(icon(
            "icons/icon-flow.svg",
            px(theme::icon_tiny()),
            theme::accent_ink(),
        ))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .when(selected_label.is_none(), |text| {
                    text.text_color(theme::text_muted())
                })
                .child(display),
        )
        .child(icon(
            if open {
                "icons/icon-chevron-down.svg"
            } else {
                "icons/icon-chevron-right.svg"
            },
            px(theme::icon_small()),
            theme::text_muted(),
        ));

        let label_selector = format!("{PICKER_PREFIX}-label");
        let wrapper_selector = PICKER_PREFIX.to_owned();
        let mut picker = div()
            .id(SharedString::from(wrapper_selector.clone()))
            .debug_selector(move || wrapper_selector.clone())
            .flex()
            .flex_col()
            .gap(px(theme::scaled(6.)))
            .w_full()
            .min_w_0()
            .child(
                div()
                    .id(SharedString::from(label_selector.clone()))
                    .debug_selector(move || label_selector.clone())
                    .text_size(px(theme::font_micro()))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(theme::text_muted())
                    .child("Example flow"),
            )
            .child(trigger);
        if open {
            picker = picker.child(self.render_panel(cx));
        }
        picker
            .on_mouse_down_out(cx.listener(|this, _: &MouseDownEvent, _, cx| {
                this.close_picker(cx);
            }))
            .into_any_element()
    }

    /// The preview dialog: the design's wide modal with a flow-tile header,
    /// the shared read-only Flow detail body, and a footer hint beside
    /// **Close** and **Use as example** (or **Selected**).
    fn render_preview(
        &self,
        preview: &PreviewState,
        viewport: Size<Pixels>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let label = preview.example.label();
        let already_selected = self
            .selected
            .as_ref()
            .is_some_and(|selected| selected.id() == preview.example.id());
        let use_label = if already_selected {
            "Selected"
        } else {
            "Use as example"
        };
        let hint = preview
            .based_on
            .as_deref()
            .map(|based_on| format!("Based on {based_on}"))
            .unwrap_or_else(|| "Example flow".to_owned());

        let header = {
            let title_selector = format!("{PREVIEW_PREFIX}-title");
            let icon_selector = format!("{PREVIEW_PREFIX}-icon");
            let close_selector = format!("{PREVIEW_PREFIX}-close");
            let close_button = div()
                .id(SharedString::from(format!("{close_selector}-button")))
                .debug_selector(move || close_selector.clone())
                .role(Role::Button)
                .aria_label("Close preview")
                .test_support()
                .cursor_pointer()
                .flex_shrink_0()
                .size(px(theme::scaled(28.)))
                .flex()
                .items_center()
                .justify_center()
                .rounded(px(6.))
                .hover(|style| style.bg(theme::raised()))
                .focus_visible(|style| style.bg(theme::raised()))
                .on_click(cx.listener(|this, _, window, cx| {
                    cx.stop_propagation();
                    this.close_preview(window, cx);
                }))
                .child(icon(
                    "icons/icon-close.svg",
                    px(theme::icon_medium()),
                    theme::text_muted(),
                ));
            div()
                .flex()
                .items_center()
                .gap(px(theme::scaled(8.)))
                .flex_shrink_0()
                .w_full()
                .min_w_0()
                .child(
                    div()
                        .id(SharedString::from(icon_selector.clone()))
                        .debug_selector(move || icon_selector.clone())
                        .flex_shrink_0()
                        .flex()
                        .items_center()
                        .justify_center()
                        .size(px(theme::scaled(26.)))
                        .rounded(px(6.))
                        .bg(theme::window_chrome())
                        .child(icon(
                            "icons/icon-flow.svg",
                            px(theme::icon_small()),
                            theme::accent_ink(),
                        )),
                )
                .child(
                    div()
                        .id(SharedString::from(title_selector.clone()))
                        .debug_selector(move || title_selector.clone())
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
                )
                .child(close_button)
        };

        let footer = {
            let hint_selector = format!("{PREVIEW_PREFIX}-hint");
            let close_selector = format!("{PREVIEW_PREFIX}-close-footer");
            let use_selector = format!("{PREVIEW_PREFIX}-use");
            let hint = div()
                .id(SharedString::from(hint_selector.clone()))
                .debug_selector(move || hint_selector.clone())
                .role(Role::Status)
                .aria_label(hint.clone())
                .test_support()
                .flex_1()
                .min_w_0()
                .truncate()
                .text_size(px(theme::font_micro()))
                .text_color(theme::text_muted())
                .child(hint);
            let close_button = quiet_button(
                SharedString::from(format!("{close_selector}-button")),
                "Close",
                true,
                theme::font_control(),
                cx.listener(|this, _, window, cx| {
                    cx.stop_propagation();
                    this.close_preview(window, cx);
                }),
            );
            let use_button = controls::button(
                SharedString::from(format!("{use_selector}-button")),
                use_label,
                controls::BtnKind::Primary(theme::on_accent()),
                theme::accent(),
                theme::font_control(),
                true,
                cx.listener(|this, _, window, cx| {
                    cx.stop_propagation();
                    this.use_preview_example(window, cx);
                }),
            );
            div()
                .flex()
                .items_center()
                .gap(px(theme::scaled(8.)))
                .flex_shrink_0()
                .w_full()
                .min_w_0()
                .child(hint)
                .child(
                    div()
                        .debug_selector(move || close_selector.clone())
                        .flex_shrink_0()
                        .child(close_button),
                )
                .child(
                    div()
                        .debug_selector(move || use_selector.clone())
                        .flex_shrink_0()
                        .child(use_button),
                )
        };

        // The dialog keeps the design's 540 px detail body where the viewport
        // has room, and shrinks it so the chrome and body stay inside the
        // 24 px-margin viewport on a short window.
        let chrome = theme::scaled(14. + 28. + 10. + 10. + 12.) + shell::control_height().as_f32();
        let available = viewport.height.as_f32() - theme::scaled(24.) - chrome;
        let body_height =
            theme::scaled(PREVIEW_BODY_HEIGHT).min(available.max(theme::scaled(240.)));
        let backdrop_selector = format!("{PREVIEW_PREFIX}-backdrop");
        let dialog_selector = PREVIEW_PREFIX.to_owned();
        div()
            .id(SharedString::from(backdrop_selector.clone()))
            .debug_selector(move || backdrop_selector.clone())
            .w(viewport.width)
            .h(viewport.height)
            .occlude()
            .bg(theme::SCRIM)
            .flex()
            .items_center()
            .justify_center()
            .p(px(theme::scaled(12.)))
            .test_support()
            .track_focus(&self.preview_focus)
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                this.preview_key(event, window, cx);
            }))
            .on_click(cx.listener(|this, _, window, cx| {
                cx.stop_propagation();
                this.close_preview(window, cx);
            }))
            .child(
                div()
                    .id(SharedString::from(dialog_selector.clone()))
                    .debug_selector(move || dialog_selector.clone())
                    .role(Role::Dialog)
                    .aria_label(format!("Example preview: {label}"))
                    .test_support()
                    .occlude()
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .on_click(|_, _, cx| cx.stop_propagation())
                    .w(px(theme::scaled(PREVIEW_WIDTH)))
                    .max_w(relative(1.))
                    .max_h(relative(1.))
                    .flex()
                    .flex_col()
                    .gap(px(theme::scaled(10.)))
                    .pt(px(theme::scaled(14.)))
                    .px(px(theme::scaled(16.)))
                    .pb(px(theme::scaled(12.)))
                    .rounded(px(10.))
                    .border_1()
                    .border_color(theme::line_strong())
                    .bg(theme::popup())
                    .shadow_lg()
                    .overflow_hidden()
                    .child(header)
                    .child(
                        div()
                            .id("flow-compose-preview-body")
                            .debug_selector(|| "flow-compose-preview-body".into())
                            .test_support()
                            .w_full()
                            .h(px(body_height))
                            .min_h_0()
                            .min_w_0()
                            .flex()
                            .flex_col()
                            .rounded(px(6.))
                            .border_1()
                            .border_color(theme::hairline())
                            .overflow_hidden()
                            .child(preview.detail.clone()),
                    )
                    .child(footer),
            )
            .into_any_element()
    }

    /// The kit textarea, with no visible label: its accessible name is
    /// **Flow description**, the design's placeholder prompts the person, and
    /// the field starts empty.
    fn render_prompt(&self, window: &Window, cx: &App) -> AnyElement {
        let focus = self.prompt.read(cx).focus_handle(cx);
        let field_selector = "flow-compose-prompt";
        field::boxed(
            field_selector,
            &focus,
            window,
            px(theme::scaled(PROMPT_MIN_HEIGHT)),
        )
        .test_support()
        .aria_label("Flow description")
        .flex_col()
        .items_start()
        .min_h(px(0.))
        .pt(px(theme::scaled(9.)))
        .pb(px(theme::scaled(9.)))
        .px(px(theme::scaled(6.)))
        .child(field::bare_area(&self.prompt).h_full())
        .into_any_element()
    }

    /// The one muted sentence under the prompt: **Generate with Warp Agent**
    /// asks Warp Agent for a draft in a temporary copy of this repository, and
    /// nothing is written to `.flow/` until **Add flow**. It names both ends
    /// of the action, so the person can tell the AI request from the write.
    fn render_cost(&self) -> AnyElement {
        div()
            .id("flow-compose-cost")
            .debug_selector(|| "flow-compose-cost".into())
            .aria_label(COST_LINE)
            .test_support()
            .w_full()
            .text_size(px(theme::font_micro()))
            .line_height(relative(1.45))
            .text_color(theme::text_muted())
            .whitespace_normal()
            .child(COST_LINE)
            .into_any_element()
    }

    /// The suggested prompt as a chip under the prompt field, never as field
    /// text: one click inserts the text into the field (which arms
    /// **Generate**), and the quiet dismiss glyph beside it drops the offer
    /// without touching the field. The offer goes once the person takes or
    /// dismisses it, never by the field changing under it.
    fn render_suggestion(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let text = self.suggestion.clone()?;
        let label = format!("{SUGGESTION_LABEL_PREFIX} {text}");
        let chip = div()
            .id("flow-compose-suggestion")
            .debug_selector(|| "flow-compose-suggestion".into())
            .role(Role::Button)
            .aria_label(label)
            .tab_index(0)
            .test_support()
            .cursor_pointer()
            .flex_1()
            .min_w_0()
            .truncate()
            .text_size(px(theme::font_micro()))
            .text_color(theme::text_dim())
            .hover(|style| style.text_color(theme::text()))
            .focus_visible(|style| style.bg(theme::raised()))
            .on_click(cx.listener(|this, _, window, cx| this.use_suggestion(window, cx)))
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                if matches!(event.keystroke.key.as_str(), "enter" | "space" | " ") {
                    this.use_suggestion(window, cx);
                    cx.stop_propagation();
                }
            }))
            .child(text);
        let dismiss = div()
            .id("flow-compose-suggestion-dismiss")
            .debug_selector(|| "flow-compose-suggestion-dismiss".into())
            .role(Role::Button)
            .aria_label(SUGGESTION_DISMISS_LABEL)
            .tab_index(0)
            .test_support()
            .cursor_pointer()
            .flex_shrink_0()
            .flex()
            .items_center()
            .rounded(px(4.))
            .hover(|style| style.bg(theme::raised()))
            .focus_visible(|style| style.bg(theme::raised()))
            .on_click(cx.listener(|this, _, _window, cx| this.dismiss_suggestion(cx)))
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, _window, cx| {
                if matches!(event.keystroke.key.as_str(), "enter" | "space" | " ") {
                    this.dismiss_suggestion(cx);
                    cx.stop_propagation();
                }
            }))
            .child(icon(
                "icons/icon-close.svg",
                px(theme::icon_tiny()),
                theme::text_muted(),
            ));
        Some(
            div()
                .flex()
                .items_center()
                .gap(px(theme::scaled(6.)))
                .w_full()
                .min_w_0()
                .child(chip)
                .child(dismiss)
                .into_any_element(),
        )
    }

    /// The bottom action row: **Generate with Warp Agent** (the primary) arms
    /// only with a non-empty description and while no job or draft owns the
    /// card; its quiet **Cancel** neighbour sits beside it. After a failed
    /// Generate the primary says **Generate again** so retry is the visible
    /// verb.
    fn render_actions(&self, cx: &mut Context<Self>) -> AnyElement {
        let description = self.prompt_text(cx);
        let can_generate = self.state.can_generate() && !description.trim().is_empty();
        let label = if self.state == ComposeState::Error {
            GENERATE_AGAIN_LABEL
        } else {
            GENERATE_LABEL
        };
        let button = controls::button(
            "flow-compose-generate-button",
            label,
            controls::BtnKind::Primary(theme::on_accent()),
            theme::accent(),
            theme::font_control(),
            can_generate,
            cx.listener(|this, _, _window, cx| this.generate(cx)),
        );
        let button_selector = "flow-compose-generate-button";
        let button = div()
            .id(SharedString::from(button_selector))
            .debug_selector(|| button_selector.into())
            .test_support()
            .role(Role::Button)
            .aria_label(label)
            .child(button);
        // The wrapper is a bare layout box over the shared button: it carries
        // the same selector so a probe finds the primary exactly where it has
        // always been. Its verb is checked by the render itself, not by a node.
        let cancel_enabled = self.state != ComposeState::Adding;
        let cancel_button = quiet_button(
            "flow-compose-cancel-button",
            "Cancel",
            cancel_enabled,
            theme::font_control(),
            cx.listener(|this, _, _window, cx| this.cancel(cx)),
        );
        div()
            .flex()
            .items_center()
            .gap(px(theme::scaled(8.)))
            .child(
                div()
                    .debug_selector(|| "flow-compose-generate".into())
                    .child(button),
            )
            .child(
                div()
                    .debug_selector(|| "flow-compose-cancel".into())
                    .child(cancel_button),
            )
            .into_any_element()
    }

    /// The inline error band: a start refusal, a failed snapshot, an invalid
    /// artifact or an Add failure that kept the draft.
    fn render_error(&self) -> AnyElement {
        let error = self.error.clone().unwrap_or_default();
        div()
            .id("flow-compose-error")
            .debug_selector(|| "flow-compose-error".into())
            .role(Role::Alert)
            .aria_label(error.clone())
            .test_support()
            .w_full()
            .text_size(px(theme::font_sub()))
            .line_height(relative(1.45))
            .text_color(theme::DANGER)
            .whitespace_normal()
            .child(error)
            .into_any_element()
    }

    /// The warning band after a successful Add whose agent install was partial
    /// or failed: the flow is already in the repository.
    fn render_notice(&self) -> AnyElement {
        let notice = self.notice.clone().unwrap_or_default();
        div()
            .id("flow-compose-notice")
            .debug_selector(|| "flow-compose-notice".into())
            .role(Role::Status)
            .aria_label(notice.clone())
            .test_support()
            .w_full()
            .text_size(px(theme::font_sub()))
            .line_height(relative(1.45))
            .text_color(theme::WARN)
            .whitespace_normal()
            .child(notice)
            .into_any_element()
    }

    /// The progress line while the host prepares or drafts the flow.
    fn render_progress(&self) -> AnyElement {
        let text = self.progress_text();
        div()
            .id("flow-compose-progress")
            .debug_selector(|| "flow-compose-progress".into())
            .role(Role::Status)
            .aria_label(text.clone())
            .test_support()
            .flex()
            .items_center()
            .gap(px(8.))
            .text_size(px(theme::font_sub()))
            .text_color(theme::text_dim())
            .child(icon(
                "icons/icon-flow.svg",
                px(theme::icon_small()),
                theme::text_muted(),
            ))
            .child(text)
            .into_any_element()
    }

    /// The draft card: one head row with the flow glyph, name and transient
    /// Based-on tag beside the right-aligned counts, the shared chip chain,
    /// and the primary **Add flow** / quiet **Discard** actions (disabled
    /// while the Add write is in flight).
    fn render_draft_card(&self, cx: &mut Context<Self>) -> AnyElement {
        let Some(draft) = self.draft.as_ref() else {
            return div().into_any_element();
        };
        let workflow = &draft.workflow;
        let name = workflow.name.clone();
        let meta = format!(
            "{} · {}",
            plural(workflow.steps.len(), "step"),
            plural(
                workflow
                    .steps
                    .iter()
                    .filter(|step| step.kind == StepKind::Gate)
                    .count(),
                "gate"
            )
        );
        let based_on = self.based_on_label();
        let adding = self.state == ComposeState::Adding;
        let can_act = self.state == ComposeState::DraftReady;
        let add_button: AnyElement = if adding {
            controls::button(
                "flow-compose-add-button",
                "Adding…",
                controls::BtnKind::Primary(theme::on_accent()),
                theme::accent(),
                theme::font_control(),
                can_act,
                cx.listener(|this, _, _window, cx| this.add_flow(cx)),
            )
        } else {
            controls::button_with_icon(
                "flow-compose-add-button",
                "Add flow",
                controls::BtnKind::Primary(theme::on_accent()),
                theme::accent(),
                theme::font_control(),
                can_act,
                controls::ButtonIcon(
                    icon(
                        "icons/icon-plus.svg",
                        px(theme::icon_small()),
                        theme::on_accent(),
                    )
                    .into_any_element(),
                ),
                cx.listener(|this, _, _window, cx| this.add_flow(cx)),
            )
        };
        let discard_button = quiet_button(
            "flow-compose-discard-button",
            "Discard",
            can_act,
            theme::font_control(),
            cx.listener(|this, _, _window, cx| this.discard(cx)),
        );

        let name_group = div()
            .flex()
            .items_center()
            .gap(px(6.))
            .child(icon(
                "icons/icon-flow.svg",
                px(theme::icon_small()),
                theme::accent_ink(),
            ))
            .child(
                div()
                    .id("flow-compose-draft-name")
                    .debug_selector(|| "flow-compose-draft-name".into())
                    .role(Role::Heading)
                    .aria_label(name.clone())
                    .test_support()
                    .min_w_0()
                    .truncate()
                    .text_size(px(theme::font_label()))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(theme::text())
                    .child(name.clone()),
            );
        let mut left = div()
            .flex_1()
            .min_w_0()
            .flex()
            .flex_wrap()
            .items_center()
            .gap_x(px(8.))
            .gap_y(px(4.))
            .child(name_group);
        if let Some(based_on) = based_on {
            left = left.child(
                div()
                    .id("flow-compose-draft-based-on")
                    .debug_selector(|| "flow-compose-draft-based-on".into())
                    .role(Role::Status)
                    .aria_label(based_on.clone())
                    .test_support()
                    .flex_shrink_0()
                    .flex()
                    .items_center()
                    .h(px(theme::PILL_HEIGHT))
                    .px(px(theme::scaled(8.)))
                    .rounded_full()
                    .border_1()
                    .border_color(theme::hairline())
                    .bg(theme::panel())
                    .text_size(px(theme::font_micro()))
                    .text_color(theme::text_dim())
                    .child(based_on),
            );
        }
        let head = div()
            .flex()
            .items_center()
            .gap(px(8.))
            .w_full()
            .min_w_0()
            .child(left)
            .child(
                div()
                    .id("flow-compose-draft-meta")
                    .debug_selector(|| "flow-compose-draft-meta".into())
                    .aria_label(meta.clone())
                    .test_support()
                    .flex_shrink_0()
                    .whitespace_nowrap()
                    .text_size(px(theme::font_micro()))
                    .text_color(theme::text_muted())
                    .child(meta),
            );
        let mut card = div()
            .id("flow-compose-draft")
            .debug_selector(|| "flow-compose-draft".into())
            .role(Role::Group)
            .aria_label(format!("Draft flow {name}"))
            .test_support()
            .flex()
            .flex_col()
            .gap(px(theme::scaled(8.)))
            .w_full()
            .p(px(theme::scaled(10.)))
            .rounded(px(6.))
            .border_1()
            .border_color(theme::border_light())
            .bg(theme::well())
            .child(head)
            .child(render_chain("flow-compose-draft-chain", workflow));
        if let Some(policy) = propose_policy(&self.repo_path, workflow) {
            let count = policy.steps.len();
            let text = format!(
                "Agent isolation: `{}` will run {} harness step{} with every skill installed on \
                 this machine — added with the flow and installed here.",
                policy.agent,
                count,
                if count == 1 { "" } else { "s" }
            );
            card = card.child(
                div()
                    .id("flow-compose-isolation")
                    .debug_selector(|| "flow-compose-isolation".into())
                    .role(Role::Status)
                    .aria_label(text.clone())
                    .test_support()
                    .text_size(px(theme::font_sub()))
                    .text_color(theme::text_dim())
                    .child(text),
            );
        }
        if adding {
            let text = "Adding the flow to the repository…";
            card = card.child(
                div()
                    .id("flow-compose-adding")
                    .debug_selector(|| "flow-compose-adding".into())
                    .role(Role::Status)
                    .aria_label(text)
                    .test_support()
                    .text_size(px(theme::font_sub()))
                    .text_color(theme::text_dim())
                    .child(text),
            );
        }
        card.child(
            div()
                .flex()
                .items_center()
                .gap(px(theme::scaled(8.)))
                .child(
                    div()
                        .debug_selector(|| "flow-compose-add".into())
                        .child(add_button),
                )
                .child(
                    div()
                        .debug_selector(|| "flow-compose-discard".into())
                        .child(discard_button),
                ),
        )
        .into_any_element()
    }
}

/// Why a draft from the host cannot be shown as addable: the graph must
/// validate, have at least one enabled step, carry a valid flow id and match
/// its canonical TOML artifact. The host validates skill/catalog choices; this
/// is the composer's last honest check before offering **Add flow**.
fn draft_problem(draft: &Draft) -> Option<String> {
    let workflow = &draft.workflow;
    let unfilled: Vec<String> = workflow
        .steps
        .iter()
        .filter(|step| {
            step.kind == StepKind::Gate && step.enabled && step.placeholder_command().is_some()
        })
        .map(|step| format!("`{}`", step.id))
        .collect();
    if !unfilled.is_empty() {
        return Some(format!(
            "gate command{} still unfilled (`REPLACE:`): {}. Replace every REPLACE: placeholder \
             with the repository's own command before Add flow",
            if unfilled.len() == 1 { "" } else { "s" },
            unfilled.join(", ")
        ));
    }
    if let Err(error) = workflow.validate() {
        return Some(format!("the draft graph is not valid: {error}"));
    }
    if !workflow.has_enabled_step() {
        return Some(
            "the draft has no enabled step; a flow that does nothing cannot be added".to_owned(),
        );
    }
    if let Err(error) = warp_flow_core::flows::validate_id(&workflow.name) {
        return Some(error.to_string());
    }
    match Workflow::parse(&draft.toml) {
        Ok(artifact) => {
            if let Err(error) = artifact.validate() {
                return Some(format!("the draft artifact is not a valid flow: {error}"));
            }
            if artifact != *workflow {
                return Some(
                    "the draft artifact does not match the validated flow graph".to_owned(),
                );
            }
        }
        Err(error) => {
            return Some(format!(
                "the draft artifact is not a validated flow: {error}"
            ));
        }
    }
    None
}

/// The inline message for a failed or unexpectedly cancelled snapshot,
/// including any teardown notes the host did not already fold into its error.
fn snapshot_error(snapshot: &AuthorSnapshot) -> String {
    let mut message = snapshot
        .error
        .clone()
        .unwrap_or_else(|| match snapshot.phase {
            AuthorPhase::Cancelled => {
                "draft generation was cancelled; no draft was kept. Generate again.".to_owned()
            }
            _ => format!("Warp Agent could not draft a flow; no draft was kept. {DRAFT_KEPT}"),
        });
    if !snapshot.cleanup_warnings.is_empty() && !message.contains("cleanup:") {
        message.push_str(&format!(
            "; cleanup: {}",
            snapshot.cleanup_warnings.join("; ")
        ));
    }
    message
}

/// The design's radio/check slot: a 16 px ring that fills with the check
/// glyph when the row is selected.
fn radio_slot(selected: bool) -> AnyElement {
    div()
        .flex()
        .flex_shrink_0()
        .items_center()
        .justify_center()
        .size(px(theme::scaled(16.)))
        .rounded(px(theme::scaled(8.)))
        .border_1()
        .border_color(if selected {
            theme::accent()
        } else {
            theme::line_strong()
        })
        .when(selected, |slot| {
            slot.child(
                icon(
                    "icons/icon-check.svg",
                    px(theme::scaled(12.)),
                    theme::accent_ink(),
                )
                .into_any_element(),
            )
        })
        .into_any_element()
}

/// The design's quiet/ghost button: no fill or edge, a `text_dim` label that
/// lifts to `text` over the raised step on hover. Used for Cancel, Discard
/// and the preview footer's Close.
fn quiet_button(
    id: impl Into<gpui::ElementId>,
    label: impl Into<SharedString>,
    enabled: bool,
    text_size: f32,
    on_click: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
) -> AnyElement {
    let label: SharedString = label.into();
    div()
        .id(id)
        .role(Role::Button)
        .aria_label(label.clone())
        .test_support()
        .flex_shrink_0()
        .h(shell::control_height())
        .px(px(theme::scaled(12.)))
        .flex()
        .items_center()
        .gap(px(theme::scaled(6.)))
        .rounded(px(6.))
        .text_size(px(text_size))
        .font_weight(FontWeight::MEDIUM)
        .text_color(theme::text_dim())
        .when(enabled, |button| {
            button
                .cursor_pointer()
                .hover(|style| style.bg(theme::raised()).text_color(theme::text()))
        })
        .when(!enabled, |button| button.opacity(0.5))
        .on_click(on_click)
        .child(label)
        .into_any_element()
}

/// The suggested prompt the repository view offers as a chip when it opens the
/// composer: an implement flow for a repository with none, or a docs flow
/// based on an existing one when it has a flow. Never a field value.
pub fn suggested_prompt(repo_name: &str, flow_name: Option<&str>) -> String {
    match flow_name {
        Some(flow) => format!("Add a docs flow based on {flow}, with no build gates."),
        None => format!("Create an implement flow for {repo_name}."),
    }
}

/// The interactive-row index of one example in the data set: row 0 is None,
/// row `n + 1` is `examples[n]`.
fn index_of_row(examples: &[ComposeExample], example: &ComposeExample) -> usize {
    examples
        .iter()
        .position(|candidate| candidate.id() == example.id())
        .map(|index| index + 1)
        .unwrap_or(0)
}

impl Render for FlowCompose {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        // A reset/`set_snapshot`/Add success has no window to clear the
        // textarea state in; apply the pending clear once a render gives us
        // one. The deferred update runs after this effect cycle.
        if self.prompt_clear_epoch != self.prompt_cleared_epoch {
            let target = self.prompt_clear_epoch;
            let prompt = self.prompt.clone();
            cx.defer_in(window, move |this, window, cx| {
                if this.prompt_cleared_epoch < target {
                    this.prompt_cleared_epoch = target;
                    prompt.update(cx, |state, cx| state.set_value("", window, cx));
                    cx.notify();
                }
            });
        }
        let viewport = window.viewport_size();
        let title_selector = "flow-compose-title";
        let title = div()
            .id(SharedString::from(title_selector))
            .debug_selector(|| title_selector.into())
            .role(Role::Heading)
            .aria_label("New flow")
            .test_support()
            .min_w_0()
            .text_size(px(theme::font_micro()))
            .font_weight(FontWeight::SEMIBOLD)
            .text_color(theme::text_muted())
            .child("New flow");
        let mut root = div()
            .id("flow-compose")
            .debug_selector(|| "flow-compose".into())
            .flex()
            .flex_col()
            .gap(px(theme::scaled(10.)))
            .w_full()
            .p(px(theme::scaled(12.)))
            .rounded(px(8.))
            .border_1()
            .border_color(theme::hairline())
            .bg(theme::panel())
            .child(title)
            .child(self.render_prompt(&*window, cx))
            .child(self.render_cost())
            .when_some(self.render_suggestion(cx), |root, suggestion| {
                root.child(suggestion)
            })
            .child(self.render_picker(&*window, cx))
            .child(self.render_actions(cx));
        if self.error.is_some() {
            root = root.child(self.render_error());
        }
        if self.notice.is_some() {
            root = root.child(self.render_notice());
        }
        if self.state == ComposeState::Generating {
            root = root.child(self.render_progress());
        }
        if self.draft.is_some()
            && matches!(self.state, ComposeState::DraftReady | ComposeState::Adding)
        {
            root = root.child(self.render_draft_card(cx));
        }

        // The preview is the only deferred overlay: the picker menu is part
        // of the card's own flow. The deferred layer keeps the modal above
        // the repository view's scroll container and siblings.
        if let Some(preview) = self.preview.as_ref() {
            let modal = self.render_preview(preview, viewport, cx);
            root = root.child(
                deferred(anchored().position(point(px(0.), px(0.))).child(modal)).with_priority(2),
            );
        }
        root
    }
}

impl EventEmitter<FlowComposeEvent> for FlowCompose {}

#[cfg(test)]
mod tests {
    use gpui::{IntoElement, TestAppContext, VisualTestContext, Window, WindowHandle, div, size};

    use super::*;

    /// An authoring host that is never asked to start in this test: the
    /// prefill path only edits the prompt and clears a prompt-requirement
    /// error, and an empty Generate refuses before reaching any host.
    struct NoopAuthor;

    impl Authoring for NoopAuthor {
        fn start(&self, _request: AuthorRequest) -> Result<(), AuthorStartError> {
            Err(AuthorStartError::EmptyDescription)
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

    struct PrefillHost {
        compose: Entity<FlowCompose>,
    }

    impl Render for PrefillHost {
        fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
            div().size_full().child(self.compose.clone())
        }
    }

    #[gpui::test]
    fn the_suggestion_is_a_chip_never_a_value_and_clears_a_stale_error(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        cx.update(theme::apply_kit_theme);
        let repo = PathBuf::from("/tmp/warpflow-prefill-probe");
        let handle: WindowHandle<PrefillHost> =
            cx.open_window(size(px(1200.), px(800.)), move |window, cx| {
                let compose = cx.new(|cx| {
                    FlowCompose::new(
                        "haulpilot",
                        repo.clone(),
                        Vec::new(),
                        Arc::new(NoopAuthor),
                        window,
                        cx,
                    )
                });
                PrefillHost { compose }
            });
        let mut visual = VisualTestContext::from_window(handle.into(), cx);
        visual.update(|window, _| window.activate_window());

        // An empty Generate arms nothing, asks no host and leaves a stale
        // prompt-requirement error in the card.
        handle
            .update(&mut visual, |host, _window, cx| {
                host.compose.update(cx, |compose, cx| compose.generate(cx));
            })
            .expect("the host window is open");
        let (state, error) = handle
            .read_with(&visual, |host, cx| {
                let compose = host.compose.read(cx);
                (compose.state(), compose.error().map(str::to_owned))
            })
            .expect("the host window is open");
        assert_eq!(state, ComposeState::Error);
        assert!(error.is_some());

        // No existing flow: offering a suggestion leaves the field empty and
        // the stale error is untouched until the person takes the chip.
        handle
            .update(&mut visual, |host, _window, cx| {
                host.compose.update(cx, |compose, _cx| {
                    compose.offer_suggested_prompt("haulpilot", None);
                });
            })
            .expect("the host window is open");
        let (prompt, suggestion, state) = handle
            .read_with(&visual, |host, cx| {
                let compose = host.compose.read(cx);
                (
                    compose.prompt_text(cx),
                    compose.suggestion().map(str::to_owned),
                    compose.state(),
                )
            })
            .expect("the host window is open");
        assert_eq!(prompt, "", "the suggestion is never the field's value");
        assert_eq!(
            suggestion.as_deref(),
            Some("Create an implement flow for haulpilot.")
        );
        assert_eq!(state, ComposeState::Error);

        // Taking the suggestion is an ordinary prompt edit: the text lands in
        // the field, the chip closes and the stale error is cleared.
        handle
            .update(&mut visual, |host, window, cx| {
                host.compose
                    .update(cx, |compose, cx| compose.use_suggestion(window, cx));
            })
            .expect("the host window is open");
        let (prompt, suggestion, state, error) = handle
            .read_with(&visual, |host, cx| {
                let compose = host.compose.read(cx);
                (
                    compose.prompt_text(cx),
                    compose.suggestion().map(str::to_owned),
                    compose.state(),
                    compose.error().map(str::to_owned),
                )
            })
            .expect("the host window is open");
        assert_eq!(prompt, "Create an implement flow for haulpilot.");
        assert_eq!(suggestion, None, "the chip closes once it has been used");
        assert_eq!(state, ComposeState::Composing);
        assert_eq!(error, None);

        // A flow exists: the docs prompt anchored to that flow's name, and
        // dismissing a chip leaves the field alone.
        handle
            .update(&mut visual, |host, _window, cx| {
                host.compose.update(cx, |compose, _cx| {
                    compose.offer_suggested_prompt("haulpilot", Some("implement"));
                });
            })
            .expect("the host window is open");
        let suggestion = handle
            .read_with(&visual, |host, cx| {
                host.compose.read(cx).suggestion().map(str::to_owned)
            })
            .expect("the host window is open");
        assert_eq!(
            suggestion.as_deref(),
            Some("Add a docs flow based on implement, with no build gates.")
        );
        handle
            .update(&mut visual, |host, _window, cx| {
                host.compose
                    .update(cx, |compose, cx| compose.dismiss_suggestion(cx));
            })
            .expect("the host window is open");
        let (prompt, suggestion) = handle
            .read_with(&visual, |host, cx| {
                let compose = host.compose.read(cx);
                (
                    compose.prompt_text(cx),
                    compose.suggestion().map(str::to_owned),
                )
            })
            .expect("the host window is open");
        assert_eq!(
            prompt, "Create an implement flow for haulpilot.",
            "dismissing a suggestion never edits the field"
        );
        assert_eq!(suggestion, None);
    }

    #[test]
    fn a_draft_with_an_unfilled_replace_gate_is_refused_by_name() {
        let toml = r#"
schema = 3
name = "draft"
revision = 1

[[step]]
id = "code"
kind = "harness"
skill = "code"

[[step]]
id = "test"
kind = "gate"
command = "REPLACE: the repository's test command"
depends_on = ["code"]
"#;
        let workflow = Workflow::parse(toml).expect("the draft parses");
        let draft = Draft {
            workflow,
            toml: toml.to_owned(),
            session: "probe".to_owned(),
            based_on: None,
            cleanup_warnings: Vec::new(),
        };
        let problem = draft_problem(&draft).expect("the placeholder draft is refused");
        assert!(
            problem.contains("REPLACE:") && problem.contains("`test`"),
            "{problem}"
        );
    }
}
