//! The Add repository page: the path field, its validation, and the candidate
//! repository facts the person sees before confirming.
//!
//! The page is a self-contained GPUI entity. It owns its path input, its
//! inline error and its [`FactsProvider`]; it never writes a file, creates a
//! folder or mutates settings. Everything the window needs to do — persist the
//! configured path, scan, adopt the repository and navigate — is behind the
//! [`ReposAddEvent`] boundary:
//!
//! - [`ReposAddEvent::Submit`] carries the resolved path after the pure
//!   [`validate_path`] rules accepted the typed folder. The integration
//!   subscribes to the page and performs the settings update, scan, adoption
//!   and navigation. A facts failure never blocks this event; the add decision
//!   is the folder's existence and the duplicate rule alone.
//! - [`ReposAddEvent::Cancel`] comes from Cancel and Escape;
//!   [`ReposAddEvent::BackToRepositories`] comes from the Back to repositories
//!   breadcrumb. Both clear the form. The page
//!   has already cleared its field and invalidated any in-flight facts probe;
//!   the integration restores the view and history entry it replaced.
//!
//! Facts are read from the candidate repository on the local computer by
//! [`crate::repo_facts`], never from Warp Station. The blocking probe runs on
//! the background executor after the typed path settles (or at submit). The
//! panel shows loading, ready (or the non-git note), or the probe's honest
//! error. A late answer for an older path is refused both by the provider's
//! token and by the page's own request generation, so it can never replace the
//! current panel. There is no git, disk or network I/O in a render path.
//!
//! Integration (Task 17): create the page with
//! `ReposAddPage::new(settings.repos.clone(), window, cx)`, subscribe to it,
//! render its entity in the detail pane, and on `Submit` perform the existing
//! settings update + scan + adopt + navigate, on `Cancel` restore the history
//! entry it replaced. [`ReposAddPage::candidate_facts`] is the ready reading
//! the integration may seed the repository strip with while the fresh scan
//! loads. A `cx.subscribe` callback has no window: if a window-scoped step
//! (`go_back`, `window.focus`) is needed, remember the event and apply it in
//! the window's render seam, as the window does for its other pending
//! requests. The page owns Escape on its root (Cancel, Back and Escape all
//! emit `Cancel`), so do not add a second Escape handler or let `Ctrl-K` steal
//! focus while it is open. A headless probe that types a path and expects the
//! facts to settle advances the executor clock by [`SETTLE_DELAY`] (the test
//! scheduler only fires a timer when its clock moves); the loading state is
//! visible before that.
//!
//! The layout follows the OpenDesign Add repository page: a banded header with
//! the **Back to repositories** link, the **Add repository** title and the
//! Cancel/Add actions; then a scrollable two-column grid (max 920, gap 16,
//! collapsing to one column on narrow windows). The left column is a bordered
//! **Folder** card with the monospaced path field, its inline validation error
//! and a resolved status line (folder name, then `· git repository · branch
//! <branch>` or `· not a git repository`), followed by the honest helper copy.
//! The right column is the bordered **Repository details** card: the identity
//! (repository name and branch/sync/working-tree pills), divided Owner,
//! Remote, Language, Build and Last commit rows, and a README section. A
//! non-git folder shows only its real file facts (language, build, README).
//! There is no Warp Station claim anywhere on this page: every fact is read
//! from the folder and its local git.
//!
//! Stable debug selectors (owned here for the integration probe):
//! `flow-add-repo-page`, `flow-add-repo-title`, `flow-add-repo-back`,
//! `flow-add-repo-path`, `flow-add-repo-path-label`, `flow-add-repo-cancel`,
//! `flow-add-repo-submit`, `flow-add-repo-error`, `flow-add-repo-resolved`,
//! `flow-add-repo-note`, `flow-add-repo-folder-card`, `flow-add-repo-grid`,
//! `flow-add-repo-facts`, `flow-add-repo-facts-title`,
//! `flow-add-repo-facts-source`, `flow-add-repo-facts-name`,
//! `flow-add-repo-facts-empty`, `flow-add-repo-loading`,
//! `flow-add-repo-facts-ready`, `flow-add-repo-facts-error`,
//! `flow-add-repo-non-git`, and `flow-add-repo-fact-<key>` for each pill and
//! row (`branch`, `tree`, `sync`, `owner`, `remote`, `language`, `build`,
//! `commit`, `readme`).

use std::path::{Path, PathBuf};
use std::time::Duration;

use gpui::prelude::*;
use gpui::{
    AnyElement, App, Context, Entity, EventEmitter, Focusable, FontWeight, KeyDownEvent, Render,
    SharedString, Window, div, px, relative,
};
use gpui_kit::TestSupportExt as _;
use gpui_kit::component::input::{InputEvent, InputState};
use warpui_kit_core::a11y::A11y;
use warpui_kit_core::{controls, field, icon, icon_data, shell};

use crate::repo_facts::{
    self, Branch, FactsProvider, FactsRequest, FactsState, LastCommit, Readme, ReadmeProblem,
    Remote, RepoFacts, Sync, WorkingTree,
};
use crate::store;
use crate::theme;

const PAGE_TITLE: &str = "Add repository";
const PATH_PLACEHOLDER: &str = "~/code/project";
const FOLDER_HELPER: &str = "A git repository on this computer; the folder is not copied.";
const FACTS_HELPER: &str = "The facts on the right are read from the repository folder and its \
                            local git. Flows are created on this page after adding.";
/// The quiet source hint on the details card. The facts are a local probe, so
/// the hint names the folder, never Warp Station.
const FACTS_SOURCE: &str = "from this folder";

/// The content grid's design metrics: the 920 px column pair, its 360 px form
/// column, and the viewport width below which the pair folds into one column.
/// These are window-pixel layout measures (like the prototype's CSS), not
/// text-scaled type: at 1500 px the design keeps two columns even when the
/// desktop text scale is large.
const ADD_GRID_MAX_WIDTH: f32 = 920.;
const ADD_FORM_WIDTH: f32 = 360.;
const ADD_GRID_BREAKPOINT: f32 = 1250.;

/// The glyphs the page needs that the app's icon set does not ship, drawn in
/// the same 24-box stroke style as the assets so they take the theme colour.
const ICON_BACK_SVG: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.9" stroke-linecap="round" stroke-linejoin="round"><path d="M19 12H5"/><path d="m12 19-7-7 7-7"/></svg>"#;
const ICON_CHECK_SVG: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M20 6 9 17l-5-5"/></svg>"#;

/// How long the path field must stay unchanged before the blocking facts
/// probe starts. Loading is shown as soon as the typed folder exists; only the
/// I/O waits for the person to pause. Exposed so a headless probe can advance
/// the test clock to the probe's start.
pub const SETTLE_DELAY: Duration = Duration::from_millis(250);

/// How much of a README the candidate panel paints before saying it is an
/// excerpt. The full text stays in [`Readme::Ready`]; the Add page never
/// pretends a partial preview is the whole file.
const README_EXCERPT_LINES: usize = 14;
const README_EXCERPT_CHARS: usize = 1_200;

/// What the path rules said about the typed folder.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum PathError {
    /// The field is empty (after trimming).
    Empty,
    /// The resolved path is not an existing folder.
    NotFolder {
        /// The resolved path as a person reads it.
        display: String,
    },
    /// An existing folder that is already a configured repository.
    Duplicate {
        /// The resolved path as a person reads it.
        display: String,
    },
}

impl PathError {
    /// The inline error the page shows for this refusal.
    pub(crate) fn message(&self) -> String {
        match self {
            Self::Empty => "Type a folder path first.".to_owned(),
            Self::NotFolder { display } => format!("{display} is not a folder."),
            Self::Duplicate { display } => format!("{display} is already in the list."),
        }
    }
}

/// What the Add page asks the window to do; the page itself mutates nothing.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ReposAddEvent {
    /// The typed path passed the add rules. The integration persists `path`
    /// with the existing settings update, scans, selects/adopts it and opens
    /// the repository view.
    Submit {
        /// The resolved configured-path spelling (the existing settings rule;
        /// never canonicalized here).
        path: PathBuf,
    },
    /// Cancel or Escape: restore the view and history entry the page
    /// replaced and drop the form.
    Cancel,
    /// The header's **Back to repositories**: leave the page and land on the
    /// Runs board with All Repos scope, dropping the form.
    BackToRepositories,
}

/// The add path rules, in one place: trim, resolve (`store::resolve_path`,
/// including `~`), require an existing folder, then refuse a duplicate of a
/// configured repository (`store::same_path`).
///
/// A folder that is not a git repository is accepted here: it is the owner's
/// configuration, and the facts panel carries the note instead. This helper
/// reads only the filesystem; it never writes.
pub(crate) fn validate_path(typed: &str, configured: &[PathBuf]) -> Result<PathBuf, PathError> {
    let typed = typed.trim();
    if typed.is_empty() {
        return Err(PathError::Empty);
    }
    let path = store::resolve_path(typed);
    let display = store::display_path(&path);
    if !path.is_dir() {
        return Err(PathError::NotFolder { display });
    }
    if configured
        .iter()
        .any(|known| store::same_path(known, &path))
    {
        return Err(PathError::Duplicate { display });
    }
    Ok(path)
}

/// The note an accepted non-git folder carries into the facts panel.
pub(crate) fn non_git_note(display_path: &str) -> String {
    format!(
        "{display_path} is not a git repository. It can still be added; a run here has no branch to merge."
    )
}

/// The non-git note for a reading, or `None` when the folder is a checkout.
pub(crate) fn facts_note(facts: &RepoFacts) -> Option<String> {
    (!facts.is_git).then(|| non_git_note(&facts.display_path))
}

/// The Add repository page.
pub struct ReposAddPage {
    /// The configured repositories the duplicate rule checks against. The
    /// integration keeps this in step with its settings; validation never
    /// reads or writes the settings itself.
    configured: Vec<PathBuf>,
    /// The monospaced folder-path field; its kit state owns the typed text and
    /// is focused when the page opens.
    input: Entity<InputState>,
    /// The inline validation error from the last submit, if it was refused.
    error: Option<String>,
    /// Candidate facts, cached per path and guarded by its own generation.
    facts: FactsProvider,
    /// This page's path request generation. A delayed probe whose generation
    /// is no longer current does not start; a finished one is refused by the
    /// provider's token as well.
    settle: u64,
    /// The input text the page last reacted to. A `Change` event with the same
    /// text (the kit emits one on some no-op edits and on Enter) must not clear
    /// the inline error or restart the preview.
    last_input: String,
}

impl ReposAddPage {
    /// Build the page with the repositories currently configured and focus the
    /// path field, ready for typing without a click.
    ///
    /// The field starts empty: a placeholder example is never a value, and
    /// there is no fixture path.
    pub fn new(configured: Vec<PathBuf>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let input = cx.new(|cx| InputState::new(window, cx).placeholder(PATH_PLACEHOLDER));
        cx.subscribe(&input, |this, _, event: &InputEvent, cx| match event {
            InputEvent::Change => this.path_changed(cx),
            InputEvent::PressEnter {
                secondary: false,
                shift: false,
            } => this.submit(cx),
            _ => {}
        })
        .detach();
        let focus = input.read(cx).focus_handle(cx);
        window.focus(&focus, cx);
        Self {
            configured,
            input,
            error: None,
            facts: FactsProvider::new(),
            settle: 0,
            last_input: String::new(),
        }
    }

    /// Put keyboard focus in the path field. [`ReposAddPage::new`] already
    /// does this on entry; the integration can call it again when the route
    /// returns to an existing page.
    pub fn focus_path(&self, window: &mut Window, cx: &mut App) {
        let focus = self.input.read(cx).focus_handle(cx);
        window.focus(&focus, cx);
    }

    /// Discard the unsaved form and start a fresh page for `configured`, with
    /// the path field focused. The integration calls this when it reuses the
    /// entity for a new visit instead of constructing a new one.
    pub fn reset(&mut self, configured: Vec<PathBuf>, window: &mut Window, cx: &mut Context<Self>) {
        self.configured = configured;
        self.input
            .update(cx, |state, cx| state.set_value("", window, cx));
        self.error = None;
        self.facts.clear();
        self.settle = self.settle.wrapping_add(1);
        self.last_input.clear();
        self.focus_path(window, cx);
        cx.notify();
    }

    /// Update the configured repositories the duplicate rule checks against.
    pub fn set_configured_repos(&mut self, configured: Vec<PathBuf>, cx: &mut Context<Self>) {
        self.configured = configured;
        cx.notify();
    }

    /// The candidate reading when it is ready, for the integration to seed the
    /// repository view while the fresh scan loads. `None` while loading or
    /// after a failed probe.
    pub fn candidate_facts(&self) -> Option<&RepoFacts> {
        self.facts.state().and_then(FactsState::ready)
    }

    /// The typed path, trimmed, when it resolves to an existing folder.
    ///
    /// This is an event-handler read (a cheap `is_dir`), never called from
    /// render: a render path must not touch the filesystem.
    fn input_path(&self, cx: &App) -> Option<PathBuf> {
        let typed = self.input.read(cx).value().trim().to_owned();
        if typed.is_empty() {
            return None;
        }
        let path = store::resolve_path(&typed);
        path.is_dir().then_some(path)
    }

    /// The path field changed: clear the stale inline error, then either show
    /// loading for the new existing folder or clear the panel for an empty or
    /// non-folder input.
    fn path_changed(&mut self, cx: &mut Context<Self>) {
        let typed = self.input.read(cx).value().to_string();
        if typed == self.last_input {
            // A no-op Change (the kit emits one on Enter and some selection
            // moves) must neither clear a just-set error nor restart a probe.
            return;
        }
        self.last_input = typed;
        self.error = None;
        self.settle = self.settle.wrapping_add(1);
        let settle = self.settle;
        let Some(path) = self.input_path(cx) else {
            // An older probe is invalidated at once, so a late reading for the
            // path the person is replacing cannot repaint the panel.
            self.facts.clear();
            cx.notify();
            return;
        };
        self.request_facts(path, settle, Some(SETTLE_DELAY), cx);
        cx.notify();
    }

    /// Ask the provider for `path` and, when it needs a probe, start the
    /// blocking probe on the background executor after `delay` (the settle
    /// window) or at once (`None`, used at submit). The local generation and
    /// the provider token both guard the answer.
    fn request_facts(
        &mut self,
        path: PathBuf,
        settle: u64,
        delay: Option<Duration>,
        cx: &mut Context<Self>,
    ) {
        match self.facts.request(&path) {
            FactsRequest::Ready(_) => {}
            FactsRequest::Probe { token, path } => {
                cx.spawn(async move |this, cx| {
                    if let Some(delay) = delay {
                        cx.background_executor().timer(delay).await;
                    }
                    let still_current = this
                        .update(cx, |page, _| page.settle == settle)
                        .unwrap_or(false);
                    if !still_current {
                        return;
                    }
                    let result = cx
                        .background_executor()
                        .spawn(async move { repo_facts::probe(&path) })
                        .await;
                    let _ = this.update(cx, |page, cx| {
                        if page.settle == settle && page.facts.complete(token, result) {
                            cx.notify();
                        }
                    });
                })
                .detach();
            }
        }
    }

    /// Submit the typed path. An invalid path sets the inline error and keeps
    /// the text; a valid one emits [`ReposAddEvent::Submit`] and never waits
    /// for the facts probe.
    ///
    /// Called for Enter in the path field, and by the Add button when the field
    /// is not empty.
    pub fn submit(&mut self, cx: &mut Context<Self>) {
        let typed = self.input.read(cx).value().trim().to_owned();
        let path = match validate_path(&typed, &self.configured) {
            Ok(path) => path,
            Err(error) => {
                self.error = Some(error.message());
                cx.notify();
                return;
            }
        };
        self.error = None;
        // At submit, make sure the preview for this folder is loading or ready.
        // A cached reading or an in-flight probe for the same folder is
        // already current; an error is retried, and a never-requested path
        // starts at once. None of this gates the add.
        let preview_current = self.facts.state().is_some_and(|state| {
            store::same_path(state.path(), &path) && !matches!(state, FactsState::Error { .. })
        });
        if !preview_current {
            self.settle = self.settle.wrapping_add(1);
            let settle = self.settle;
            self.request_facts(path.clone(), settle, None, cx);
        }
        cx.notify();
        cx.emit(ReposAddEvent::Submit { path });
    }

    /// The Add button's press. A disabled (empty) Add is a no-op, matching the
    /// kit's disabled look; Enter in the empty field still reports the empty
    /// path error through [`ReposAddPage::submit`].
    fn submit_from_button(&mut self, cx: &mut Context<Self>) {
        if self.input.read(cx).value().trim().is_empty() {
            return;
        }
        self.submit(cx);
    }

    /// Drop the unsaved form and any in-flight facts probe without emitting.
    fn discard_form(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.input
            .update(cx, |state, cx| state.set_value("", window, cx));
        self.error = None;
        self.facts.clear();
        self.settle = self.settle.wrapping_add(1);
        self.last_input.clear();
        cx.notify();
    }

    /// Cancel or Escape: clear the unsaved form, invalidate any in-flight
    /// facts probe and ask the integration to restore the prior view.
    pub fn cancel(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.discard_form(window, cx);
        cx.emit(ReposAddEvent::Cancel);
    }

    /// The Back to repositories breadcrumb: clear the form and ask the
    /// integration to land on the Runs board with All Repos scope.
    pub fn back_to_repositories(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.discard_form(window, cx);
        cx.emit(ReposAddEvent::BackToRepositories);
    }

    /// The typed path, for the headless probe.
    #[doc(hidden)]
    pub fn path_for_probe(&self, cx: &App) -> String {
        self.input.read(cx).value().to_string()
    }

    /// The inline validation error, for the headless probe.
    #[doc(hidden)]
    pub fn error_for_probe(&self) -> Option<String> {
        self.error.clone()
    }

    /// The candidate facts state, for the headless probe.
    #[doc(hidden)]
    pub fn facts_state_for_probe(&self) -> Option<FactsState> {
        self.facts.state().cloned()
    }

    /// The ready candidate facts, for the headless probe.
    #[doc(hidden)]
    pub fn facts_for_probe(&self) -> Option<RepoFacts> {
        self.candidate_facts().cloned()
    }

    /// Whether the Add button is enabled right now, for the headless probe.
    #[doc(hidden)]
    pub fn can_submit_for_probe(&self, cx: &App) -> bool {
        !self.input.read(cx).value().trim().is_empty()
    }
}

impl EventEmitter<ReposAddEvent> for ReposAddPage {}

impl Render for ReposAddPage {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.render_page(window, cx)
    }
}

/// The wording of one facts row: never a guess, an explicit `Unknown` when the
/// probe did not determine the field.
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
    match (&remote.host, &remote.owner_repo) {
        (Some(host), Some(owner_repo)) => {
            format!("{host}/{}/{}", owner_repo.owner, owner_repo.repo)
        }
        (Some(host), None) => match &remote.path {
            Some(path) => format!("{host}/{path}"),
            None => remote.url.clone(),
        },
        (None, _) => remote.url.clone(),
    }
}

/// The name the page uses for a folder: its own last segment, falling back to
/// the displayed path when there is none (a filesystem root).
fn folder_name(path: &Path) -> String {
    path.file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .filter(|name| !name.is_empty())
        .unwrap_or_else(|| store::display_path(path))
}

/// The resolved status fragments after the folder name: the git reality for a
/// checkout, or the plain "not a git repository" for a folder that is not one.
fn resolved_words(facts: &RepoFacts) -> String {
    if facts.is_git {
        format!("git repository · branch {}", branch_words(&facts.branch))
    } else {
        "not a git repository".to_owned()
    }
}

/// The "Owner" row value: the `owner` of an `owner/repo` origin, or the
/// design's explicit empty mark when the local remote does not name one.
fn owner_words(origin: Option<&Remote>) -> String {
    origin
        .and_then(Remote::owner)
        .map(str::to_owned)
        .unwrap_or_else(|| "—".to_owned())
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
    let name = path.display();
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
/// page only says "excerpt" when it really is one.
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

impl ReposAddPage {
    /// The header band: the **Back to repositories** link above the title on
    /// the left, the Cancel and primary Add actions on the right. There is no
    /// header subtitle in the design.
    fn render_header(&self, can_submit: bool, cx: &mut Context<Self>) -> AnyElement {
        let back = div()
            .id("flow-add-repo-back")
            .debug_selector(|| "flow-add-repo-back".into())
            .a11y_button("Back to repositories")
            .test_support()
            .tab_index(0)
            .cursor_pointer()
            .h(px(theme::scaled(24.)))
            .flex()
            .items_center()
            .gap(px(theme::scaled(4.)))
            .rounded(px(6.))
            .text_size(px(theme::font_sub()))
            .text_color(theme::text_muted())
            .hover(|style| style.text_color(theme::text()))
            .focus_visible(|style| style.bg(theme::raised()))
            .on_click(cx.listener(|this, _, window, cx| {
                this.back_to_repositories(window, cx);
            }))
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                if matches!(event.keystroke.key.as_str(), "enter" | "space" | " ") {
                    this.back_to_repositories(window, cx);
                    cx.stop_propagation();
                }
            }))
            .child(icon_data(
                ICON_BACK_SVG,
                px(theme::icon_tiny()),
                theme::text_muted(),
            ))
            .child("Back to repositories");
        let title = div()
            .id("flow-add-repo-title")
            .debug_selector(|| "flow-add-repo-title".into())
            .role(gpui::Role::Heading)
            .aria_label(PAGE_TITLE)
            .test_support()
            .flex_1()
            .min_w_0()
            .truncate()
            .text_size(px(theme::font_screen_title()))
            .font_weight(FontWeight::SEMIBOLD)
            .text_color(theme::text())
            .child(PAGE_TITLE);
        let headmain = div()
            .flex()
            .flex_col()
            .gap(px(theme::scaled(2.)))
            .flex_1()
            .min_w_0()
            .child(back)
            .child(title);
        let cancel = div()
            .debug_selector(|| "flow-add-repo-cancel".into())
            .flex_shrink_0()
            .child(controls::button(
                "flow-add-repo-cancel-btn",
                "Cancel",
                controls::BtnKind::Chip,
                theme::accent(),
                theme::font_control(),
                true,
                cx.listener(|this, _, window, cx| this.cancel(window, cx)),
            ));
        let submit = div()
            .debug_selector(|| "flow-add-repo-submit".into())
            .flex_shrink_0()
            .child(controls::button_with_icon(
                "flow-add-repo-submit-btn",
                "Add repository",
                controls::BtnKind::Primary(theme::on_accent()),
                theme::accent(),
                theme::font_control(),
                can_submit,
                controls::ButtonIcon(
                    div()
                        .text_size(px(theme::font_control()))
                        .text_color(theme::on_accent())
                        .child("+")
                        .into_any_element(),
                ),
                cx.listener(|this, _, _, cx| this.submit_from_button(cx)),
            ));
        let actions = div()
            .flex_none()
            .flex()
            .items_center()
            .gap(px(theme::scaled(8.)))
            .pb(px(theme::scaled(2.)))
            .child(cancel)
            .child(submit);
        div()
            .debug_selector(|| "flow-add-repo-head".into())
            .flex_shrink_0()
            .flex()
            .flex_row()
            .items_end()
            .gap(px(theme::scaled(24.)))
            .px(px(theme::scaled(22.)))
            .pt(px(theme::scaled(14.)))
            .pb(px(theme::scaled(16.)))
            .border_b_1()
            .border_color(theme::hairline())
            .bg(theme::window_chrome())
            .child(headmain)
            .child(actions)
            .into_any_element()
    }

    fn render_page(&self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let path_text = self.input.read(cx).value().to_string();
        let can_submit = !path_text.trim().is_empty();
        let focus = self.input.read(cx).focus_handle(cx);
        let error = self.error.clone();
        let facts_state = self.facts.state().cloned();
        let wide = window.viewport_size().width >= px(ADD_GRID_BREAKPOINT);

        let mut folder_card = div()
            .id("flow-add-repo-folder-card")
            .debug_selector(|| "flow-add-repo-folder-card".into())
            .flex()
            .flex_col()
            .gap(px(theme::scaled(10.)))
            .p(px(theme::scaled(14.)))
            .rounded(px(8.))
            .border_1()
            .border_color(theme::hairline())
            .bg(theme::panel())
            .child(
                div()
                    .debug_selector(|| "flow-add-repo-path-label".into())
                    .text_size(px(theme::font_micro()))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(theme::text_dim())
                    .child("Folder"),
            )
            .child(
                field::boxed("flow-add-repo-path", &focus, window, shell::field_height())
                    .child(icon(
                        "icons/icon-repos.svg",
                        px(theme::icon_tiny()),
                        theme::text_muted(),
                    ))
                    .child(field::mono_input(&self.input).aria_label("Folder path")),
            );
        if let Some(error) = error {
            folder_card = folder_card.child(
                div()
                    .id("flow-add-repo-error")
                    .debug_selector(|| "flow-add-repo-error".into())
                    .role(gpui::Role::Alert)
                    .aria_label(error.clone())
                    .text_size(px(theme::font_sub()))
                    .line_height(relative(1.3))
                    .text_color(theme::DANGER)
                    .child(error),
            );
        }
        if let Some(resolved) = resolved_line(facts_state.as_ref()) {
            folder_card = folder_card.child(resolved);
        }

        let notes = div()
            .debug_selector(|| "flow-add-repo-note".into())
            .flex()
            .flex_col()
            .gap(px(theme::scaled(10.)))
            .text_size(px(theme::font_micro()))
            .line_height(relative(1.45))
            .text_color(theme::text_muted())
            .child(FOLDER_HELPER)
            .child(FACTS_HELPER);

        let form = div()
            .id("flow-add-repo-form")
            .debug_selector(|| "flow-add-repo-form".into())
            .flex()
            .flex_col()
            .gap(px(theme::scaled(10.)))
            .min_w_0()
            .when(wide, |column| column.w(px(ADD_FORM_WIDTH)).flex_none())
            .when(!wide, |column| column.w_full())
            .child(folder_card)
            .child(notes);

        let grid = div()
            .id("flow-add-repo-grid")
            .debug_selector(|| "flow-add-repo-grid".into())
            .w_full()
            .max_w(px(ADD_GRID_MAX_WIDTH))
            .flex()
            .gap(px(16.))
            .items_start()
            .when(wide, |grid| grid.flex_row())
            .when(!wide, |grid| grid.flex_col())
            .child(form)
            .child(self.render_facts(wide));

        let body = div()
            .id("flow-add-repo-body")
            .debug_selector(|| "flow-add-repo-body".into())
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .bg(theme::well())
            .px(px(24.))
            .pt(px(18.))
            .pb(px(28.))
            .child(grid);

        div()
            .id("flow-add-repo-page")
            .debug_selector(|| "flow-add-repo-page".into())
            .aria_label(PAGE_TITLE)
            .flex()
            .flex_col()
            .flex_1()
            .min_w_0()
            .min_h_0()
            .bg(theme::well())
            .capture_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                if event.keystroke.key == "escape" {
                    this.cancel(window, cx);
                    cx.stop_propagation();
                }
            }))
            .child(self.render_header(can_submit, cx))
            .child(body)
            .into_any_element()
    }

    /// The Repository details card: one bordered card that always exists, with
    /// the current provider state inside it. Its title row carries a small
    /// mark, the card title and a quiet local source hint.
    fn render_facts(&self, wide: bool) -> AnyElement {
        let head = div()
            .flex()
            .flex_row()
            .items_center()
            .gap(px(theme::scaled(8.)))
            .min_w_0()
            .child(
                div()
                    .flex_none()
                    .flex()
                    .items_center()
                    .justify_center()
                    .size(px(theme::scaled(24.)))
                    .rounded(px(6.))
                    .bg(theme::well())
                    .child(icon(
                        "icons/icon-repos.svg",
                        px(theme::icon_tiny()),
                        theme::accent_ink(),
                    )),
            )
            .child(
                div()
                    .id("flow-add-repo-facts-title")
                    .debug_selector(|| "flow-add-repo-facts-title".into())
                    .role(gpui::Role::Heading)
                    .aria_label("Repository details")
                    .test_support()
                    .flex_none()
                    .text_size(px(theme::font_label()))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(theme::text())
                    .child("Repository details"),
            )
            .child(
                div()
                    .id("flow-add-repo-facts-source")
                    .debug_selector(|| "flow-add-repo-facts-source".into())
                    .aria_label("Repository details read from the local folder")
                    .test_support()
                    .min_w_0()
                    .truncate()
                    .text_size(px(theme::font_micro()))
                    .text_color(theme::text_muted())
                    .child(FACTS_SOURCE),
            );
        let content = match self.facts.state() {
            None => facts_idle(),
            Some(FactsState::Loading { path }) => facts_loading(path),
            Some(FactsState::Ready(facts)) => facts_ready(facts),
            Some(FactsState::Error { path, message }) => facts_error(path, message),
        };
        div()
            .id("flow-add-repo-facts")
            .debug_selector(|| "flow-add-repo-facts".into())
            .flex()
            .flex_col()
            .gap(px(theme::scaled(10.)))
            .min_w_0()
            .rounded(px(8.))
            .border_1()
            .border_color(theme::hairline())
            .bg(theme::panel())
            .px(px(theme::scaled(16.)))
            .py(px(theme::scaled(14.)))
            .when(wide, |card| card.flex_1())
            .when(!wide, |card| card.w_full())
            .child(head)
            .child(content)
            .into_any_element()
    }
}

/// The resolved status line under the path field: the folder's name, then what
/// the local reading says about it. A ready reading carries the check mark;
/// loading says so plainly; a failed probe names the failure without inventing
/// a repository. There is no line before the typed folder resolves.
fn resolved_line(state: Option<&FactsState>) -> Option<AnyElement> {
    let state = state?;
    let (path, words, ready) = match state {
        FactsState::Loading { path } => (path, "reading…".to_owned(), false),
        FactsState::Ready(facts) => (&facts.path, resolved_words(facts), true),
        FactsState::Error { path, .. } => (path, "details could not be read".to_owned(), false),
    };
    let name = folder_name(path);
    let aria_label = format!("{name} · {words}");
    let mut line = div()
        .id("flow-add-repo-resolved")
        .debug_selector(|| "flow-add-repo-resolved".into())
        .role(gpui::Role::Status)
        .aria_label(aria_label)
        .test_support()
        .flex()
        .items_center()
        .gap(px(theme::scaled(6.)))
        .min_w_0()
        .text_size(px(theme::font_micro()))
        .line_height(relative(1.3))
        .text_color(theme::text_dim());
    if ready {
        line = line.child(icon_data(ICON_CHECK_SVG, px(theme::icon_tiny()), theme::OK));
    } else if matches!(state, FactsState::Error { .. }) {
        line = line.child(icon(
            "icons/icon-info.svg",
            px(theme::icon_tiny()),
            theme::text_muted(),
        ));
    }
    Some(
        line.child(
            div()
                .flex_none()
                .font_weight(FontWeight::MEDIUM)
                .text_color(theme::text_dim())
                .child(name),
        )
        .child(
            div()
                .min_w_0()
                .whitespace_normal()
                .text_color(theme::text_muted())
                .child(format!("· {words}")),
        )
        .into_any_element(),
    )
}

/// The quiet state before a candidate folder is entered.
fn facts_idle() -> AnyElement {
    div()
        .id("flow-add-repo-facts-empty")
        .debug_selector(|| "flow-add-repo-facts-empty".into())
        .role(gpui::Role::Status)
        .flex()
        .flex_col()
        .gap(px(6.))
        .text_size(px(theme::font_sub()))
        .line_height(relative(1.45))
        .text_color(theme::text_dim())
        .child("Enter an existing folder to preview its repository details.")
        .child(div().text_color(theme::text_muted()).child(
            "Branch, working tree, sync, remote owner, language and build, last commit \
                     and README are read from the folder and its local git repository.",
        ))
        .into_any_element()
}

/// The loading state for `path`, shown while the background probe runs.
fn facts_loading(path: &Path) -> AnyElement {
    let display = store::display_path(path);
    div()
        .id("flow-add-repo-loading")
        .debug_selector(|| "flow-add-repo-loading".into())
        .role(gpui::Role::Status)
        .aria_label(format!("Reading repository details from {display}"))
        .flex()
        .items_center()
        .gap(px(8.))
        .text_size(px(theme::font_sub()))
        .text_color(theme::text_dim())
        .child(format!("Reading repository details from {display}…"))
        .into_any_element()
}

/// The honest failure state; it never blocks adding a valid folder.
fn facts_error(path: &Path, message: &str) -> AnyElement {
    let display = store::display_path(path);
    let summary = format!("Repository details could not be read for {display}.");
    let label = format!("{summary} {message}");
    div()
        .id("flow-add-repo-facts-error")
        .debug_selector(|| "flow-add-repo-facts-error".into())
        .role(gpui::Role::Alert)
        .aria_label(label)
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
        .line_height(relative(1.3))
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
                .child("The folder can still be added if it exists; the facts are only a preview."),
        )
        .into_any_element()
}

/// The ready reading: the repository name and, for a checkout, its branch,
/// sync and working-tree pills, then divided label/value rows and a README
/// section. A plain folder gets only its real file facts (language, build,
/// README) and the non-git note.
fn facts_ready(facts: &RepoFacts) -> AnyElement {
    let name = folder_name(&facts.path);
    let mut identity = div()
        .flex()
        .flex_row()
        .flex_wrap()
        .items_center()
        .gap(px(theme::scaled(8.)))
        .min_w_0()
        .child(
            div()
                .id("flow-add-repo-facts-name")
                .debug_selector(|| "flow-add-repo-facts-name".into())
                .role(gpui::Role::Heading)
                .aria_label(name.clone())
                .test_support()
                .min_w_0()
                .truncate()
                .text_size(px(theme::font_list_title()))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(theme::text())
                .child(name),
        );
    if facts.is_git {
        identity = identity.child(fact_pill(
            "flow-add-repo-fact-branch",
            branch_words(&facts.branch),
            Some(
                icon(
                    "icons/icon-branch.svg",
                    px(theme::icon_tiny()),
                    theme::text_muted(),
                )
                .into_any_element(),
            ),
            false,
        ));
        if !matches!(facts.sync, Sync::Unknown) {
            identity = identity.child(fact_pill(
                "flow-add-repo-fact-sync",
                sync_words(facts.sync),
                None,
                false,
            ));
        }
        let clean = matches!(facts.working_tree, WorkingTree::Clean);
        identity = identity.child(fact_pill(
            "flow-add-repo-fact-tree",
            working_tree_words(facts.working_tree),
            clean.then(|| {
                div()
                    .size(px(theme::scaled(6.)))
                    .rounded_full()
                    .bg(theme::OK)
                    .into_any_element()
            }),
            clean,
        ));
    }
    let mut panel = div()
        .debug_selector(|| "flow-add-repo-facts-ready".into())
        .flex()
        .flex_col()
        .gap(px(theme::scaled(10.)))
        .min_w_0()
        .child(identity);
    if let Some(note) = facts_note(facts) {
        panel = panel.child(facts_note_line(&note));
    }
    panel = panel.child(if facts.is_git {
        git_rows(facts)
    } else {
        file_rows(facts)
    });
    panel.child(readme_fact(&facts.readme)).into_any_element()
}

/// One pill in the identity row (branch, sync, working tree). The clean
/// working tree is the pill that takes the success colour and a dot.
fn fact_pill(
    selector: &'static str,
    label: String,
    leading: Option<AnyElement>,
    ok: bool,
) -> AnyElement {
    let mut pill = div()
        .id(selector)
        .debug_selector(move || selector.to_owned())
        .role(gpui::Role::Status)
        .aria_label(label.clone())
        .test_support()
        .flex()
        .flex_none()
        .items_center()
        .gap(px(theme::scaled(5.)))
        .h(px(theme::scaled(theme::PILL_HEIGHT)))
        .px(px(theme::scaled(8.)))
        .rounded(px(theme::scaled(11.)))
        .border_1()
        .border_color(theme::hairline())
        .bg(theme::panel())
        .text_size(px(theme::font_micro()))
        .text_color(if ok { theme::OK } else { theme::text_dim() });
    if let Some(leading) = leading {
        pill = pill.child(leading);
    }
    pill.child(label).into_any_element()
}

/// One divided label/value row in the details card's grid.
fn fact_row_with(
    key: &'static str,
    label: &'static str,
    aria_value: String,
    value: AnyElement,
    first: bool,
) -> AnyElement {
    let selector = format!("flow-add-repo-fact-{key}");
    let aria_label = format!("{label}: {aria_value}");
    div()
        .id(SharedString::from(selector.clone()))
        .debug_selector(move || selector.clone())
        .aria_label(aria_label)
        .test_support()
        .flex()
        .items_start()
        .gap(px(theme::scaled(10.)))
        .py(px(theme::scaled(7.)))
        .min_w_0()
        .when(!first, |row| {
            row.border_t_1().border_color(theme::border_light())
        })
        .child(
            div()
                .flex_none()
                .w(px(theme::scaled(88.)))
                .text_size(px(theme::font_micro()))
                .line_height(relative(1.45))
                .text_color(theme::text_muted())
                .child(label),
        )
        .child(div().flex_1().min_w_0().child(value))
        .into_any_element()
}

fn fact_row(key: &'static str, label: &'static str, value: String, first: bool) -> AnyElement {
    let aria_value = value.clone();
    let value_element = div()
        .min_w_0()
        .whitespace_normal()
        .text_size(px(theme::font_sub()))
        .line_height(relative(1.45))
        .text_color(theme::text_dim())
        .child(value)
        .into_any_element();
    fact_row_with(key, label, aria_value, value_element, first)
}

/// The last commit: the short hash in mono, the subject and the relative age,
/// or the honest "No commits yet" (a repository can be ready with none).
fn commit_row(facts: &RepoFacts, first: bool) -> AnyElement {
    let aria_value = last_commit_words(facts.last_commit.as_ref());
    let value = match &facts.last_commit {
        Some(commit) => {
            let mut row = div()
                .flex()
                .flex_row()
                .flex_wrap()
                .items_baseline()
                .gap(px(theme::scaled(6.)))
                .min_w_0()
                .child(
                    div()
                        .flex_none()
                        .font_family(theme::code_font())
                        .text_size(px(theme::font_mono_meta()))
                        .text_color(theme::text_dim())
                        .child(commit.short_hash.clone()),
                )
                .child(
                    div()
                        .min_w_0()
                        .whitespace_normal()
                        .text_size(px(theme::font_sub()))
                        .line_height(relative(1.45))
                        .text_color(theme::text_dim())
                        .child(commit.subject.clone()),
                );
            if let Some(age) = commit_age(commit) {
                row = row.child(
                    div()
                        .flex_none()
                        .text_size(px(theme::font_micro()))
                        .text_color(theme::text_muted())
                        .child(format!("· {age}")),
                );
            }
            row.into_any_element()
        }
        None => div()
            .text_size(px(theme::font_sub()))
            .text_color(theme::text_dim())
            .child("No commits yet")
            .into_any_element(),
    };
    fact_row_with("commit", "Last commit", aria_value, value, first)
}

/// The git facts shown as divided rows: Owner, Remote, Language, Build and
/// Last commit. Only real reading fields populate them; an absent field is the
/// design's explicit empty mark, never a guess.
fn git_rows(facts: &RepoFacts) -> AnyElement {
    let remote = remote_words(facts.origin.as_ref());
    let remote_value = div()
        .min_w_0()
        .whitespace_normal()
        .font_family(theme::code_font())
        .text_size(px(theme::font_mono_meta()))
        .line_height(relative(1.45))
        .text_color(theme::text_dim())
        .child(remote.clone())
        .into_any_element();
    let language = facts
        .language_build
        .as_ref()
        .map(|value| value.language.clone())
        .unwrap_or_else(|| "—".to_owned());
    let build = facts
        .language_build
        .as_ref()
        .and_then(|value| value.build.clone())
        .unwrap_or_else(|| "—".to_owned());
    div()
        .flex()
        .flex_col()
        .min_w_0()
        .border_t_1()
        .border_color(theme::border_light())
        .child(fact_row(
            "owner",
            "Owner",
            owner_words(facts.origin.as_ref()),
            true,
        ))
        .child(fact_row_with(
            "remote",
            "Remote",
            remote,
            remote_value,
            false,
        ))
        .child(fact_row("language", "Language", language, false))
        .child(fact_row("build", "Build", build, false))
        .child(commit_row(facts, false))
        .into_any_element()
}

/// A plain folder has no branch, tree, sync, remote or commit to report. Its
/// root manifests are still real files, so only language and build are shown.
fn file_rows(facts: &RepoFacts) -> AnyElement {
    let language = facts
        .language_build
        .as_ref()
        .map(|value| value.language.clone())
        .unwrap_or_else(|| "—".to_owned());
    let build = facts
        .language_build
        .as_ref()
        .and_then(|value| value.build.clone())
        .unwrap_or_else(|| "—".to_owned());
    div()
        .flex()
        .flex_col()
        .min_w_0()
        .border_t_1()
        .border_color(theme::border_light())
        .child(fact_row("language", "Language", language, true))
        .child(fact_row("build", "Build", build, false))
        .into_any_element()
}

/// The quiet non-git note inside the details card; it is only built for a
/// reading whose folder is not a checkout.
fn facts_note_line(note: &str) -> AnyElement {
    div()
        .id("flow-add-repo-non-git")
        .debug_selector(|| "flow-add-repo-non-git".into())
        .role(gpui::Role::Status)
        .aria_label(note.to_owned())
        .test_support()
        .flex()
        .items_start()
        .gap(px(theme::scaled(6.)))
        .min_w_0()
        .text_size(px(theme::font_micro()))
        .line_height(relative(1.3))
        .text_color(theme::text_muted())
        .child(icon(
            "icons/icon-info.svg",
            px(theme::icon_tiny()),
            theme::text_muted(),
        ))
        .child(div().flex_1().min_w_0().child(note.to_owned()))
        .into_any_element()
}

/// The README section: an honest missing/unavailable line, or a bounded
/// excerpt of the real text (never the whole file silently truncated).
fn readme_fact(readme: &Readme) -> AnyElement {
    let mut block = div()
        .id("flow-add-repo-fact-readme")
        .debug_selector(|| "flow-add-repo-fact-readme".into())
        .flex()
        .flex_col()
        .gap(px(theme::scaled(4.)))
        .min_w_0()
        .border_t_1()
        .border_color(theme::border_light())
        .pt(px(theme::scaled(10.)))
        .child(
            div()
                .text_size(px(theme::font_micro()))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(theme::text_dim())
                .child("README"),
        );
    match readme {
        Readme::Missing => {
            block = block.child(
                div()
                    .text_size(px(theme::font_sub()))
                    .line_height(relative(1.45))
                    .text_color(theme::text_muted())
                    .child("No README found at the repository root."),
            );
        }
        Readme::Ready { path, text } => {
            if text.trim().is_empty() {
                block = block.child(
                    div()
                        .text_size(px(theme::font_sub()))
                        .text_color(theme::text_muted())
                        .child(format!("{} is empty.", path.display())),
                );
            } else {
                let (excerpt, truncated) =
                    readme_excerpt(text, README_EXCERPT_LINES, README_EXCERPT_CHARS);
                block = block.child(
                    div()
                        .min_w_0()
                        .whitespace_normal()
                        .text_size(px(theme::font_sub()))
                        .line_height(relative(1.45))
                        .text_color(theme::text_dim())
                        .child(excerpt),
                );
                if truncated {
                    block = block.child(
                        div()
                            .text_size(px(theme::font_micro()))
                            .text_color(theme::text_muted())
                            .child(format!("Showing the first part of {}.", path.display())),
                    );
                }
            }
        }
        Readme::Unavailable { path, problem } => {
            block = block.child(
                div()
                    .min_w_0()
                    .whitespace_normal()
                    .text_size(px(theme::font_sub()))
                    .line_height(relative(1.3))
                    .text_color(theme::text_dim())
                    .child(readme_problem_text(path, problem)),
            );
        }
    }
    block.into_any_element()
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::fs;
    use std::path::Path;
    use std::process::Command;
    use std::rc::Rc;
    use std::sync::atomic::{AtomicU64, Ordering};

    use gpui::{
        IntoElement, Modifiers, Point, TestAppContext, VisualTestContext, WindowHandle, size,
    };

    use super::*;

    static NEXT_SCRATCH: AtomicU64 = AtomicU64::new(1);

    /// A unique scratch folder that cleans itself up, including on a panic.
    struct Scratch {
        root: PathBuf,
    }

    impl Scratch {
        fn new(name: &str) -> Self {
            let n = NEXT_SCRATCH.fetch_add(1, Ordering::Relaxed);
            let root = std::env::temp_dir().join(format!(
                "warpflow-repos-add-{name}-{}-{n}",
                std::process::id()
            ));
            let _ = fs::remove_dir_all(&root);
            fs::create_dir_all(&root).expect("scratch folder");
            Self { root }
        }

        fn folder(&self, name: &str) -> PathBuf {
            let path = self.root.join(name);
            fs::create_dir_all(&path).expect("scratch repository folder");
            path
        }

        fn git_repo(&self, name: &str) -> PathBuf {
            let repo = self.folder(name);
            git(&repo, &["init", "--initial-branch=main", "--quiet"]);
            git(&repo, &["config", "user.email", "probe@example.com"]);
            git(&repo, &["config", "user.name", "Add Page Probe"]);
            git(&repo, &["config", "commit.gpgsign", "false"]);
            fs::write(
                repo.join("Cargo.toml"),
                "[package]\nname = \"probe\"\nversion = \"0.1.0\"\n",
            )
            .expect("manifest");
            fs::write(repo.join("README.md"), "# Probe\n\nA probe repository.\n").expect("readme");
            git(&repo, &["add", "-A"]);
            git(&repo, &["commit", "--quiet", "-m", "probe"]);
            repo
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.root);
        }
    }

    fn git(dir: &Path, args: &[&str]) {
        let output = Command::new("git")
            .args(args)
            .current_dir(dir)
            .env("GIT_TERMINAL_PROMPT", "0")
            .output()
            .expect("git runs");
        assert!(
            output.status.success(),
            "git {args:?} in {} failed: {}",
            dir.display(),
            String::from_utf8_lossy(&output.stderr)
        );
    }

    /// A minimal host that renders only the page and records the events it
    /// emits, the way the window will subscribe once the route is wired.
    struct TestHost {
        page: Entity<ReposAddPage>,
        events: Rc<RefCell<Vec<ReposAddEvent>>>,
    }

    impl TestHost {
        fn new(configured: Vec<PathBuf>, window: &mut Window, cx: &mut Context<Self>) -> Self {
            let events: Rc<RefCell<Vec<ReposAddEvent>>> = Rc::new(RefCell::new(Vec::new()));
            let page = cx.new(|cx| ReposAddPage::new(configured, window, cx));
            let sink = Rc::clone(&events);
            cx.subscribe(&page, move |_host, _page, event: &ReposAddEvent, cx| {
                sink.borrow_mut().push(event.clone());
                cx.notify();
            })
            .detach();
            Self { page, events }
        }
    }

    impl Render for TestHost {
        fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
            div()
                .size_full()
                .flex()
                .flex_row()
                .child(self.page.clone().into_any_element())
        }
    }

    fn settle(cx: &mut VisualTestContext) {
        // The facts probe waits a short settle window before it starts; the
        // test scheduler only fires a timer when the clock moves.
        cx.executor().advance_clock(SETTLE_DELAY);
        for _ in 0..4 {
            cx.run_until_parked();
            draw(cx);
        }
    }

    fn draw(cx: &mut VisualTestContext) {
        cx.update(|window, cx| drop(window.draw(cx)));
    }

    fn open(
        configured: Vec<PathBuf>,
        cx: &mut TestAppContext,
    ) -> (WindowHandle<TestHost>, VisualTestContext) {
        cx.update(gpui_kit::init);
        cx.update(theme::apply_kit_theme);
        let handle = cx.open_window(size(px(1100.), px(760.)), |window, cx| {
            TestHost::new(configured, window, cx)
        });
        let mut visual = VisualTestContext::from_window(handle.into(), cx);
        visual.update(|window, _| window.activate_window());
        settle(&mut visual);
        (handle, visual)
    }

    fn selector(name: &str) -> &'static str {
        Box::leak(name.to_string().into_boxed_str())
    }

    fn bounds(cx: &mut VisualTestContext, name: &str) -> Option<gpui::Bounds<gpui::Pixels>> {
        cx.debug_bounds(selector(name))
    }

    fn click(cx: &mut VisualTestContext, name: &str) {
        let bounds = bounds(cx, name).unwrap_or_else(|| panic!("{name} is missing from the frame"));
        let center = Point {
            x: bounds.origin.x + bounds.size.width / 2.,
            y: bounds.origin.y + bounds.size.height / 2.,
        };
        cx.simulate_click(center, Modifiers::default());
        settle(cx);
    }

    fn page_entity(
        handle: WindowHandle<TestHost>,
        cx: &mut VisualTestContext,
    ) -> Entity<ReposAddPage> {
        handle
            .read_with(cx, |host, _| host.page.clone())
            .expect("the host window is open")
    }

    fn events(handle: WindowHandle<TestHost>, cx: &mut VisualTestContext) -> Vec<ReposAddEvent> {
        handle
            .read_with(cx, |host, _| host.events.borrow().clone())
            .expect("the host window is open")
    }

    fn with_page<R>(
        handle: WindowHandle<TestHost>,
        cx: &mut VisualTestContext,
        read: impl FnOnce(&ReposAddPage, &App) -> R,
    ) -> R {
        handle
            .read_with(cx, |host, cx| {
                let page = host.page.read(cx);
                read(page, cx)
            })
            .expect("the host window is open")
    }

    fn error(handle: WindowHandle<TestHost>, cx: &mut VisualTestContext) -> Option<String> {
        with_page(handle, cx, |page, _| page.error_for_probe())
    }

    fn typed_path(handle: WindowHandle<TestHost>, cx: &mut VisualTestContext) -> String {
        with_page(handle, cx, |page, cx| page.path_for_probe(cx))
    }

    /// Set the path directly and run the page's change handler without parking
    /// the executor, so a test can observe the loading state before the probe
    /// completes.
    fn set_path(handle: WindowHandle<TestHost>, cx: &mut VisualTestContext, path: &str) {
        let page = page_entity(handle, cx);
        cx.update(|window, cx| {
            page.update(cx, |page, cx| {
                page.input
                    .update(cx, |state, cx| state.set_value(path, window, cx));
                page.path_changed(cx);
            });
        });
    }

    fn facts_state(
        handle: WindowHandle<TestHost>,
        cx: &mut VisualTestContext,
    ) -> Option<FactsState> {
        with_page(handle, cx, |page, _| page.facts_state_for_probe())
    }

    fn facts(handle: WindowHandle<TestHost>, cx: &mut VisualTestContext) -> Option<RepoFacts> {
        with_page(handle, cx, |page, _| page.facts_for_probe())
    }

    // ---- validation and wording -------------------------------------------

    #[test]
    fn empty_and_whitespace_input_is_refused_with_its_message() {
        let configured = Vec::new();
        for typed in ["", "   ", "\t\n"] {
            assert_eq!(validate_path(typed, &configured), Err(PathError::Empty));
            assert_eq!(
                PathError::Empty.message(),
                "Type a folder path first.",
                "the empty path error says what to do"
            );
        }
    }

    #[test]
    fn a_missing_folder_or_a_file_is_refused_with_the_displayed_path() {
        let scratch = Scratch::new("missing");
        let missing = scratch.root.join("not-there");
        let display = store::display_path(&missing);
        assert_eq!(
            validate_path(&missing.to_string_lossy(), &[]),
            Err(PathError::NotFolder {
                display: display.clone()
            })
        );
        assert_eq!(
            PathError::NotFolder {
                display: display.clone()
            }
            .message(),
            format!("{display} is not a folder.")
        );

        let file = scratch.root.join("a-file");
        fs::write(&file, "not a folder").expect("scratch file");
        assert_eq!(
            validate_path(&file.to_string_lossy(), &[]),
            Err(PathError::NotFolder {
                display: store::display_path(&file)
            }),
            "a file is not an existing folder"
        );
    }

    #[test]
    fn duplicate_configured_paths_are_refused_after_resolution() {
        let scratch = Scratch::new("duplicate");
        let existing = scratch.folder("existing");
        let other = scratch.folder("other");
        let configured = vec![existing.clone()];

        assert_eq!(
            validate_path(&existing.to_string_lossy(), &configured),
            Err(PathError::Duplicate {
                display: store::display_path(&existing)
            })
        );
        // `store::same_path` compares the resolved targets, so a spelling with
        // a trailing dot is the same configured folder.
        let trailing_dot = format!("{}/.", existing.display());
        assert_eq!(
            validate_path(&trailing_dot, &configured),
            Err(PathError::Duplicate {
                display: store::display_path(Path::new(&trailing_dot))
            }),
            "the duplicate rule follows store::same_path"
        );
        assert_eq!(
            validate_path(&other.to_string_lossy(), &configured),
            Ok(other)
        );
    }

    #[test]
    fn a_non_git_folder_is_accepted_and_carries_the_note() {
        let scratch = Scratch::new("non-git");
        let plain = scratch.folder("plain");
        assert_eq!(
            validate_path(&plain.to_string_lossy(), &[]),
            Ok(plain.clone()),
            "a folder that is not a git repository is accepted"
        );

        let facts = repo_facts::probe(&plain).expect("the facts probe reads a plain folder");
        assert!(!facts.is_git);
        let note = facts_note(&facts).expect("a non-git reading carries the note");
        assert!(note.contains("not a git repository"), "{note}");
        assert!(note.contains(&store::display_path(&plain)), "{note}");
        assert_eq!(resolved_words(&facts), "not a git repository");

        let mut git_facts = facts.clone();
        git_facts.is_git = true;
        assert_eq!(facts_note(&git_facts), None, "a checkout has no note");
        git_facts.branch = Branch::Named("main".into());
        assert_eq!(
            resolved_words(&git_facts),
            "git repository · branch main",
            "a checkout's resolved line names its branch"
        );
    }

    #[test]
    fn facts_wording_names_every_field_and_never_invents_one() {
        assert_eq!(branch_words(&Branch::Named("main".into())), "main");
        assert_eq!(
            branch_words(&Branch::Detached {
                commit: "abc1234".into()
            }),
            "Detached at abc1234"
        );
        assert_eq!(
            branch_words(&Branch::Unborn("main".into())),
            "main (no commits yet)"
        );
        assert_eq!(branch_words(&Branch::Unknown), "Unknown");

        assert_eq!(working_tree_words(WorkingTree::Clean), "Clean");
        assert_eq!(
            working_tree_words(WorkingTree::Uncommitted(1)),
            "1 uncommitted file"
        );
        assert_eq!(
            working_tree_words(WorkingTree::Uncommitted(3)),
            "3 uncommitted files"
        );
        assert_eq!(working_tree_words(WorkingTree::Unknown), "Unknown");

        assert_eq!(sync_words(Sync::InSync), "In sync");
        assert_eq!(sync_words(Sync::Ahead(1)), "Ahead 1 commit");
        assert_eq!(sync_words(Sync::Ahead(2)), "Ahead 2 commits");
        assert_eq!(sync_words(Sync::Behind(3)), "Behind 3 commits");
        assert_eq!(
            sync_words(Sync::Diverged {
                ahead: 2,
                behind: 3
            }),
            "Ahead 2 commits, behind 3 commits"
        );
        assert_eq!(sync_words(Sync::NoUpstream), "No upstream");
        assert_eq!(sync_words(Sync::NoRemote), "No remote");
        assert_eq!(sync_words(Sync::Unknown), "Unknown");

        assert_eq!(remote_words(None), "No origin remote");
        let owned = crate::repo_facts::parse_remote("git@github.com:acme/widget.git");
        assert_eq!(remote_words(Some(&owned)), "github.com/acme/widget");
        assert_eq!(owner_words(Some(&owned)), "acme");
        let host_only = crate::repo_facts::parse_remote("https://github.com/acme");
        assert_eq!(remote_words(Some(&host_only)), "github.com/acme");
        assert_eq!(owner_words(Some(&host_only)), "—");
        assert_eq!(owner_words(None), "—");

        assert_eq!(folder_name(Path::new("/tmp/project")), "project");
        assert_eq!(folder_name(Path::new("/")), "/");

        assert_eq!(last_commit_words(None), "No commits yet");
        let commit = LastCommit {
            short_hash: "abc1234".into(),
            subject: "Fix the login".into(),
            time: std::time::SystemTime::now(),
        };
        let words = last_commit_words(Some(&commit));
        assert!(words.starts_with("abc1234 · Fix the login"), "{words}");

        assert_eq!(
            readme_problem_text(
                Path::new("README.md"),
                &ReadmeProblem::TooLarge {
                    bytes: 300_000,
                    limit: 262_144
                }
            ),
            "README.md is 300000 bytes, over the 262144-byte limit, so its text is not shown."
        );
        assert_eq!(
            readme_problem_text(Path::new("README"), &ReadmeProblem::NotUtf8),
            "README is not valid UTF-8, so its text cannot be shown."
        );
        assert!(
            readme_problem_text(
                Path::new("README.md"),
                &ReadmeProblem::Unreadable("permission denied".into())
            )
            .contains("permission denied")
        );
    }

    #[test]
    fn readme_excerpts_are_bounded_and_report_truncation() {
        assert_eq!(
            readme_excerpt("# Title\n\nBody.\n", 14, 1_200),
            ("# Title\n\nBody.".to_owned(), false)
        );
        let many_lines: String = (0..20).map(|n| format!("line {n}\n")).collect();
        let (excerpt, truncated) = readme_excerpt(&many_lines, 3, 1_200);
        assert_eq!(excerpt, "line 0\nline 1\nline 2");
        assert!(truncated, "the extra lines are reported, not hidden");

        let (excerpt, truncated) = readme_excerpt("abcdefghij", 14, 4);
        assert_eq!(excerpt, "abcd");
        assert!(truncated, "a cut character limit is reported");
    }

    // ---- the component in a minimal host ----------------------------------

    #[gpui::test]
    fn page_renders_its_controls_focuses_the_path_and_submits_on_enter(cx: &mut TestAppContext) {
        let scratch = Scratch::new("page");
        let repo = scratch.git_repo("repo");
        let (handle, mut cx) = open(Vec::new(), cx);

        for name in [
            "flow-add-repo-page",
            "flow-add-repo-title",
            "flow-add-repo-back",
            "flow-add-repo-path",
            "flow-add-repo-path-label",
            "flow-add-repo-folder-card",
            "flow-add-repo-cancel",
            "flow-add-repo-submit",
            "flow-add-repo-note",
            "flow-add-repo-facts",
            "flow-add-repo-facts-title",
            "flow-add-repo-facts-empty",
        ] {
            assert!(bounds(&mut cx, name).is_some(), "the page carries {name}");
        }
        assert!(
            bounds(&mut cx, "flow-add-repo-error").is_none(),
            "no error is drawn before a submit"
        );
        assert!(
            !with_page(handle, &mut cx, |page, cx| page.can_submit_for_probe(cx)),
            "Add is disabled while the field is empty"
        );

        // The field is focused on entry: typing reaches it without a click.
        cx.simulate_input(&repo.to_string_lossy());
        assert_eq!(
            typed_path(handle, &mut cx),
            repo.to_string_lossy(),
            "the page opens on the path field"
        );
        settle(&mut cx);
        assert!(bounds(&mut cx, "flow-add-repo-facts-ready").is_some());
        assert!(bounds(&mut cx, "flow-add-repo-loading").is_none());
        assert!(
            bounds(&mut cx, "flow-add-repo-resolved").is_some(),
            "a ready reading resolves the folder under the path field"
        );
        assert!(
            bounds(&mut cx, "flow-add-repo-non-git").is_none(),
            "a valid git repository never shows the non-git note"
        );
        for name in [
            "flow-add-repo-fact-branch",
            "flow-add-repo-fact-tree",
            "flow-add-repo-fact-sync",
            "flow-add-repo-fact-owner",
            "flow-add-repo-fact-remote",
            "flow-add-repo-fact-language",
            "flow-add-repo-fact-build",
            "flow-add-repo-fact-commit",
            "flow-add-repo-fact-readme",
            "flow-add-repo-facts-name",
            "flow-add-repo-facts-source",
        ] {
            assert!(
                bounds(&mut cx, name).is_some(),
                "the ready facts carry {name}"
            );
        }
        let read = facts(handle, &mut cx).expect("the facts reading is ready");
        assert!(read.is_git);
        assert_eq!(read.branch, Branch::Named("main".into()));
        assert_eq!(
            read.language_build
                .as_ref()
                .map(|value| value.language.as_str()),
            Some("Rust")
        );
        assert!(read.last_commit.is_some());
        assert!(matches!(read.readme, Readme::Ready { .. }));

        // Enter in the field submits the valid folder, the same event the Add
        // button emits, and leaves the add to the integration.
        cx.simulate_keystrokes("enter");
        settle(&mut cx);
        assert_eq!(
            events(handle, &mut cx),
            vec![ReposAddEvent::Submit { path: repo.clone() }]
        );
        assert_eq!(error(handle, &mut cx), None);
    }

    #[gpui::test]
    fn a_settled_path_shows_loading_then_ready_and_late_paths_are_ignored(cx: &mut TestAppContext) {
        let scratch = Scratch::new("loading");
        let alpha = scratch.git_repo("alpha");
        let beta = scratch.git_repo("beta");
        let missing = scratch.root.join("not-there");
        let (handle, mut cx) = open(Vec::new(), cx);

        // Loading is visible before the settle window and probe finish.
        set_path(handle, &mut cx, &alpha.to_string_lossy());
        draw(&mut cx);
        assert!(
            matches!(
                facts_state(handle, &mut cx),
                Some(FactsState::Loading { .. })
            ),
            "the panel loads as soon as the typed folder exists"
        );
        assert!(bounds(&mut cx, "flow-add-repo-loading").is_some());
        assert!(bounds(&mut cx, "flow-add-repo-facts-ready").is_none());

        settle(&mut cx);
        assert!(bounds(&mut cx, "flow-add-repo-facts-ready").is_some());
        assert!(bounds(&mut cx, "flow-add-repo-loading").is_none());
        let read = facts(handle, &mut cx).expect("alpha is ready");
        assert!(
            store::same_path(&read.path, &alpha),
            "the panel describes alpha"
        );

        // Replacing a valid path with a non-folder clears the panel and never
        // paints alpha's late reading.
        set_path(handle, &mut cx, &missing.to_string_lossy());
        settle(&mut cx);
        assert_eq!(
            facts_state(handle, &mut cx),
            None,
            "a non-folder has no facts to paint"
        );
        assert!(bounds(&mut cx, "flow-add-repo-facts-empty").is_some());
        assert!(bounds(&mut cx, "flow-add-repo-facts-ready").is_none());

        // Two settled changes in one frame: only the newest path's probe may
        // win, so the older token/answer cannot replace the panel.
        let page = page_entity(handle, &mut cx);
        cx.update(|window, cx| {
            page.update(cx, |page, cx| {
                page.input.update(cx, |state, cx| {
                    state.set_value(alpha.to_string_lossy(), window, cx)
                });
                page.path_changed(cx);
                page.input.update(cx, |state, cx| {
                    state.set_value(beta.to_string_lossy(), window, cx)
                });
                page.path_changed(cx);
            });
        });
        settle(&mut cx);
        let read = facts(handle, &mut cx).expect("the newest path is ready");
        assert!(
            store::same_path(&read.path, &beta),
            "the panel describes beta, not the superseded alpha"
        );
        assert!(
            !store::same_path(&read.path, &alpha),
            "a late answer for the old path never replaces the current panel"
        );
    }

    #[gpui::test]
    fn empty_missing_and_duplicate_paths_show_errors_and_keep_the_text(cx: &mut TestAppContext) {
        let scratch = Scratch::new("errors");
        let existing = scratch.git_repo("existing");
        let fresh = scratch.folder("fresh");
        let missing = scratch.root.join("not-there");
        let (handle, mut cx) = open(vec![existing.clone()], cx);

        // Enter in the empty field reports the empty path; the disabled Add
        // itself is a no-op and leaves the message alone.
        cx.simulate_keystrokes("enter");
        settle(&mut cx);
        assert_eq!(
            error(handle, &mut cx).as_deref(),
            Some("Type a folder path first.")
        );
        assert!(bounds(&mut cx, "flow-add-repo-error").is_some());
        click(&mut cx, "flow-add-repo-submit");
        assert_eq!(
            error(handle, &mut cx).as_deref(),
            Some("Type a folder path first."),
            "the disabled Add is a no-op"
        );
        assert!(events(handle, &mut cx).is_empty());

        // Missing folder: the error is inline, the text stays, no event.
        set_path(handle, &mut cx, &missing.to_string_lossy());
        settle(&mut cx);
        cx.simulate_keystrokes("enter");
        settle(&mut cx);
        let missing_error = error(handle, &mut cx).expect("the missing folder is refused");
        assert!(missing_error.contains("is not a folder"), "{missing_error}");
        assert_eq!(typed_path(handle, &mut cx), missing.to_string_lossy());
        assert!(bounds(&mut cx, "flow-add-repo-error").is_some());
        assert!(bounds(&mut cx, "flow-add-repo-facts-empty").is_some());
        assert!(events(handle, &mut cx).is_empty());

        // Duplicate of a configured repository: named inline, text kept.
        set_path(handle, &mut cx, &existing.to_string_lossy());
        settle(&mut cx);
        cx.simulate_keystrokes("enter");
        settle(&mut cx);
        let duplicate_error = error(handle, &mut cx).expect("the duplicate is refused");
        assert!(
            duplicate_error.contains("already in the list"),
            "{duplicate_error}"
        );
        assert_eq!(typed_path(handle, &mut cx), existing.to_string_lossy());
        assert!(events(handle, &mut cx).is_empty());

        // Editing clears the stale error; a valid folder then submits.
        set_path(handle, &mut cx, &fresh.to_string_lossy());
        assert_eq!(
            error(handle, &mut cx),
            None,
            "editing clears the stale error"
        );
        settle(&mut cx);
        cx.simulate_keystrokes("enter");
        settle(&mut cx);
        assert_eq!(
            events(handle, &mut cx),
            vec![ReposAddEvent::Submit {
                path: fresh.clone()
            }]
        );
        assert_eq!(error(handle, &mut cx), None);
        assert!(bounds(&mut cx, "flow-add-repo-error").is_none());
    }

    #[gpui::test]
    fn a_non_git_folder_shows_the_note_and_is_accepted_without_writes(cx: &mut TestAppContext) {
        let scratch = Scratch::new("non-git-page");
        let plain = scratch.folder("plain");
        fs::write(plain.join("README.md"), "# Plain folder\n").expect("readme");
        let before: Vec<_> = {
            let mut names: Vec<_> = fs::read_dir(&plain)
                .expect("plain folder")
                .flatten()
                .map(|entry| entry.file_name())
                .collect();
            names.sort();
            names
        };
        let (handle, mut cx) = open(Vec::new(), cx);

        set_path(handle, &mut cx, &plain.to_string_lossy());
        settle(&mut cx);
        assert!(bounds(&mut cx, "flow-add-repo-non-git").is_some());
        assert!(
            bounds(&mut cx, "flow-add-repo-resolved").is_some(),
            "a plain folder still resolves under the path field"
        );
        assert!(
            bounds(&mut cx, "flow-add-repo-fact-branch").is_none(),
            "a non-git folder invents no git facts"
        );
        assert!(
            bounds(&mut cx, "flow-add-repo-fact-owner").is_none(),
            "a non-git folder invents no owner"
        );
        assert!(
            bounds(&mut cx, "flow-add-repo-fact-remote").is_none(),
            "a non-git folder invents no remote"
        );
        assert!(
            bounds(&mut cx, "flow-add-repo-fact-commit").is_none(),
            "a non-git folder invents no commit"
        );
        assert!(bounds(&mut cx, "flow-add-repo-fact-readme").is_some());
        let read = facts(handle, &mut cx).expect("the plain folder facts are ready");
        assert!(!read.is_git);
        assert!(matches!(read.readme, Readme::Ready { .. }));

        cx.simulate_keystrokes("enter");
        settle(&mut cx);
        assert_eq!(
            events(handle, &mut cx),
            vec![ReposAddEvent::Submit {
                path: plain.clone()
            }],
            "a non-git folder is still accepted"
        );
        let after: Vec<_> = {
            let mut names: Vec<_> = fs::read_dir(&plain)
                .expect("plain folder")
                .flatten()
                .map(|entry| entry.file_name())
                .collect();
            names.sort();
            names
        };
        assert_eq!(before, after, "the page never writes to the folder");
    }

    #[gpui::test]
    fn a_facts_error_is_reported_and_does_not_block_a_valid_folder(cx: &mut TestAppContext) {
        let scratch = Scratch::new("facts-error");
        let vanishing = scratch.folder("vanishing");
        let (handle, mut cx) = open(Vec::new(), cx);

        // The folder exists when the path is read, so loading starts; removing
        // it before the probe runs makes the probe fail honestly.
        set_path(handle, &mut cx, &vanishing.to_string_lossy());
        fs::remove_dir_all(&vanishing).expect("remove the folder before probing");
        settle(&mut cx);
        let state = facts_state(handle, &mut cx).expect("the probe reported an error");
        assert!(
            matches!(state, FactsState::Error { .. }),
            "a failed probe is an error state: {state:?}"
        );
        assert!(
            state
                .error_message()
                .is_some_and(|message| !message.is_empty()),
            "the facts error names what failed"
        );
        assert!(bounds(&mut cx, "flow-add-repo-facts-error").is_some());
        assert!(bounds(&mut cx, "flow-add-repo-facts-ready").is_none());
        assert!(bounds(&mut cx, "flow-add-repo-loading").is_none());

        // Put the folder back and submit without a new change event: the add
        // decision is the folder rule, not the facts probe, so it succeeds.
        fs::create_dir_all(&vanishing).expect("put the folder back");
        let page = page_entity(handle, &mut cx);
        cx.update(|window, cx| {
            page.update(cx, |page, cx| {
                page.input.update(cx, |state, cx| {
                    state.set_value(vanishing.to_string_lossy(), window, cx)
                });
            });
        });
        cx.simulate_keystrokes("enter");
        settle(&mut cx);
        assert_eq!(
            events(handle, &mut cx),
            vec![ReposAddEvent::Submit {
                path: vanishing.clone()
            }],
            "a facts failure does not prevent a valid folder from being added"
        );
    }

    #[gpui::test]
    fn escape_cancel_and_back_emit_their_events_and_discard_the_form(cx: &mut TestAppContext) {
        let scratch = Scratch::new("cancel");
        let repo = scratch.git_repo("repo");
        let (handle, mut cx) = open(Vec::new(), cx);

        set_path(handle, &mut cx, &repo.to_string_lossy());
        settle(&mut cx);
        assert!(facts(handle, &mut cx).is_some());

        cx.simulate_keystrokes("escape");
        settle(&mut cx);
        assert_eq!(events(handle, &mut cx), vec![ReposAddEvent::Cancel]);
        assert_eq!(typed_path(handle, &mut cx), "", "Escape discards the form");
        assert_eq!(
            facts_state(handle, &mut cx),
            None,
            "the preview is discarded"
        );
        assert_eq!(error(handle, &mut cx), None);

        // Cancel and Back both clear the form, but the Back breadcrumb emits
        // its own event so the integration can land on the repositories board.
        set_path(handle, &mut cx, &repo.to_string_lossy());
        settle(&mut cx);
        click(&mut cx, "flow-add-repo-cancel");
        assert_eq!(
            events(handle, &mut cx),
            vec![ReposAddEvent::Cancel, ReposAddEvent::Cancel]
        );
        assert_eq!(typed_path(handle, &mut cx), "");

        set_path(handle, &mut cx, &repo.to_string_lossy());
        settle(&mut cx);
        click(&mut cx, "flow-add-repo-back");
        assert_eq!(
            events(handle, &mut cx),
            vec![
                ReposAddEvent::Cancel,
                ReposAddEvent::Cancel,
                ReposAddEvent::BackToRepositories
            ]
        );
        assert_eq!(typed_path(handle, &mut cx), "");
    }

    #[gpui::test]
    fn a_refused_submit_leaves_the_text_and_never_writes_a_folder(cx: &mut TestAppContext) {
        let scratch = Scratch::new("no-write");
        let missing = scratch.root.join("should-not-be-created");
        let (handle, mut cx) = open(Vec::new(), cx);

        set_path(handle, &mut cx, &missing.to_string_lossy());
        settle(&mut cx);
        cx.simulate_keystrokes("enter");
        settle(&mut cx);
        assert!(error(handle, &mut cx).is_some());
        assert_eq!(typed_path(handle, &mut cx), missing.to_string_lossy());
        assert!(
            !missing.exists(),
            "the Add page never creates the folder it refuses"
        );
        assert!(events(handle, &mut cx).is_empty());
    }
}
