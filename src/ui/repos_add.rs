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
//! - [`ReposAddEvent::Cancel`] comes from Cancel, Back and Escape. The page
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
//! Stable debug selectors (owned here for the integration probe):
//! `flow-add-repo-page`, `flow-add-repo-title`, `flow-add-repo-back`,
//! `flow-add-repo-path`, `flow-add-repo-cancel`, `flow-add-repo-submit`,
//! `flow-add-repo-error`, `flow-add-repo-note`, `flow-add-repo-facts`,
//! `flow-add-repo-facts-empty`, `flow-add-repo-loading`,
//! `flow-add-repo-facts-ready`, `flow-add-repo-facts-error`,
//! `flow-add-repo-non-git`, and `flow-add-repo-fact-<key>` for each row
//! (`root`, `branch`, `tree`, `sync`, `remote`, `language`, `commit`,
//! `readme`).

use std::path::{Path, PathBuf};
use std::time::Duration;

use gpui::prelude::*;
use gpui::{
    AnyElement, App, Context, Entity, EventEmitter, Focusable, FontWeight, KeyDownEvent, Render,
    SharedString, Window, div, px, relative,
};
use gpui_kit::component::input::{InputEvent, InputState};
use warpui_kit_core::tooltip::tooltip_text;
use warpui_kit_core::{controls, field, icon, shell};

use crate::repo_facts::{
    self, Branch, FactsProvider, FactsRequest, FactsState, LanguageBuild, LastCommit, Readme,
    ReadmeProblem, Remote, RepoFacts, Sync, WorkingTree,
};
use crate::store;
use crate::theme;

const PAGE_TITLE: &str = "Add repository";
const PAGE_SUBTITLE: &str = "Add a folder to Warp Flow. Repository details are read from the \
                            repository on this computer, not from Warp Station.";
const PATH_PLACEHOLDER: &str = "~/code/project";
const FOLDER_NOTE: &str =
    "A folder that is not a git repository is still accepted; a run there has no branch to merge.";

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
    /// Cancel, Back or Escape: restore the view and history entry the page
    /// replaced and drop the form.
    Cancel,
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

    /// Cancel, Back or Escape: clear the unsaved form, invalidate any in-flight
    /// facts probe and ask the integration to restore the prior view.
    pub fn cancel(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.input
            .update(cx, |state, cx| state.set_value("", window, cx));
        self.error = None;
        self.facts.clear();
        self.settle = self.settle.wrapping_add(1);
        self.last_input.clear();
        cx.notify();
        cx.emit(ReposAddEvent::Cancel);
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
    fn render_page(&self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let path_text = self.input.read(cx).value().to_string();
        let can_submit = !path_text.trim().is_empty();
        let focus = self.input.read(cx).focus_handle(cx);
        let error = self.error.clone();

        let header = div()
            .debug_selector(|| "flow-add-repo-head".into())
            .flex_shrink_0()
            .flex()
            .flex_col()
            .gap(px(2.))
            .px(px(theme::scaled(shell::DETAIL_PADDING)))
            .pt(px(16.))
            .pb(px(12.))
            .border_b_1()
            .border_color(theme::hairline())
            .bg(theme::panel())
            .child(
                div()
                    .flex()
                    .flex_row()
                    .items_center()
                    .gap(px(10.))
                    .child(div().debug_selector(|| "flow-add-repo-back".into()).child(
                        controls::button(
                            "flow-add-repo-back-btn",
                            "Back to repositories",
                            controls::BtnKind::Chip,
                            theme::accent(),
                            theme::font_control(),
                            true,
                            cx.listener(|this, _, window, cx| this.cancel(window, cx)),
                        ),
                    ))
                    .child(
                        div()
                            .id("flow-add-repo-title")
                            .debug_selector(|| "flow-add-repo-title".into())
                            .role(gpui::Role::Heading)
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .text_size(px(theme::font_screen_title()))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(theme::text())
                            .child(PAGE_TITLE),
                    )
                    .child(
                        div()
                            .debug_selector(|| "flow-add-repo-cancel".into())
                            .child(controls::button(
                                "flow-add-repo-cancel-btn",
                                "Cancel",
                                controls::BtnKind::Chip,
                                theme::accent(),
                                theme::font_control(),
                                true,
                                cx.listener(|this, _, window, cx| this.cancel(window, cx)),
                            )),
                    )
                    .child(
                        div()
                            .debug_selector(|| "flow-add-repo-submit".into())
                            .child(controls::button(
                                "flow-add-repo-submit-btn",
                                "Add repository",
                                controls::BtnKind::Primary(theme::on_accent()),
                                theme::accent(),
                                theme::font_control(),
                                can_submit,
                                cx.listener(|this, _, _, cx| this.submit_from_button(cx)),
                            )),
                    ),
            )
            .child(
                div()
                    .debug_selector(|| "flow-add-repo-subtitle".into())
                    .text_size(px(theme::font_sub()))
                    .text_color(theme::text_muted())
                    .child(PAGE_SUBTITLE),
            );

        let mut left = div()
            .id("flow-add-repo-form")
            .debug_selector(|| "flow-add-repo-form".into())
            .flex()
            .flex_col()
            .gap(px(10.))
            .flex_1()
            .min_w_0()
            .min_h_0()
            .overflow_y_scroll()
            .p(px(theme::scaled(shell::DETAIL_PADDING)))
            .child(
                div()
                    .debug_selector(|| "flow-add-repo-path-label".into())
                    .text_size(px(theme::font_label()))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(theme::text_dim())
                    .child("Folder path"),
            )
            .child(
                field::boxed("flow-add-repo-path", &focus, window, shell::field_height())
                    .child(field::mono_input(&self.input).aria_label("Folder path")),
            );
        if let Some(error) = error {
            left = left.child(
                div()
                    .id("flow-add-repo-error")
                    .debug_selector(|| "flow-add-repo-error".into())
                    .role(gpui::Role::Alert)
                    .aria_label(error.clone())
                    .text_size(px(theme::font_sub()))
                    .line_height(relative(1.35))
                    .text_color(theme::DANGER)
                    .child(error),
            );
        }
        left = left.child(
            div()
                .debug_selector(|| "flow-add-repo-note".into())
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
                .child(div().flex_1().min_w_0().child(FOLDER_NOTE)),
        );

        div()
            .id("flow-add-repo-page")
            .debug_selector(|| "flow-add-repo-page".into())
            .aria_label(PAGE_TITLE)
            .flex()
            .flex_col()
            .flex_1()
            .min_w_0()
            .min_h_0()
            .bg(theme::panel())
            .capture_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                if event.keystroke.key == "escape" {
                    this.cancel(window, cx);
                    cx.stop_propagation();
                }
            }))
            .child(header)
            .child(
                div()
                    .id("flow-add-repo-body")
                    .debug_selector(|| "flow-add-repo-body".into())
                    .flex()
                    .flex_row()
                    .flex_1()
                    .min_h_0()
                    .child(left)
                    .child(self.render_facts()),
            )
            .into_any_element()
    }

    /// The Repository details panel: one container that always exists, with
    /// the current provider state inside it.
    fn render_facts(&self) -> AnyElement {
        div()
            .id("flow-add-repo-facts")
            .debug_selector(|| "flow-add-repo-facts".into())
            .flex()
            .flex_col()
            .gap(px(10.))
            .flex_1()
            .min_w_0()
            .min_h_0()
            .overflow_y_scroll()
            .border_l_1()
            .border_color(theme::hairline())
            .bg(theme::panel())
            .p(px(theme::scaled(shell::DETAIL_PADDING)))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(2.))
                    .child(
                        div()
                            .id("flow-add-repo-facts-title")
                            .debug_selector(|| "flow-add-repo-facts-title".into())
                            .role(gpui::Role::Heading)
                            .text_size(px(theme::font_heading()))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(theme::text())
                            .child("Repository details"),
                    )
                    .child(
                        div()
                            .debug_selector(|| "flow-add-repo-facts-source".into())
                            .text_size(px(theme::font_sub()))
                            .text_color(theme::text_muted())
                            .child(
                                "Read from the repository on this computer, never from Warp Station.",
                            ),
                    ),
            )
            .child(match self.facts.state() {
                None => facts_idle(),
                Some(FactsState::Loading { path }) => facts_loading(path),
                Some(FactsState::Ready(facts)) => facts_ready(facts),
                Some(FactsState::Error { path, message }) => facts_error(path, message),
            })
            .into_any_element()
    }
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
        .line_height(relative(1.4))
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
                .child("The folder can still be added if it exists; the facts are only a preview."),
        )
        .into_any_element()
}

/// The ready reading: git facts for a checkout, only the real file facts and
/// the not-a-git note for a plain folder, the README either way.
fn facts_ready(facts: &RepoFacts) -> AnyElement {
    let mut panel = div()
        .debug_selector(|| "flow-add-repo-facts-ready".into())
        .flex()
        .flex_col()
        .gap(px(10.))
        .min_w_0()
        .child(
            div()
                .debug_selector(|| "flow-add-repo-facts-path".into())
                .font_family(theme::code_font())
                .text_size(px(theme::font_mono_meta()))
                .text_color(theme::text_muted())
                .child(facts.display_path.clone()),
        );

    if let Some(note) = facts_note(facts) {
        panel = panel.child(facts_banner(&note));
    }
    if facts.is_git {
        if let Some(root) = &facts.root
            && root != &facts.path
        {
            panel = panel.child(fact_row("root", "Git root", store::display_path(root)));
        }
        panel = panel
            .child(fact_row("branch", "Branch", branch_words(&facts.branch)))
            .child(fact_row(
                "tree",
                "Working tree",
                working_tree_words(facts.working_tree),
            ))
            .child(fact_row("sync", "Sync", sync_words(facts.sync)))
            .child(fact_row(
                "remote",
                "Remote / owner",
                remote_words(facts.origin.as_ref()),
            ))
            .child(fact_row(
                "language",
                "Language / build",
                language_build_words(facts.language_build.as_ref()),
            ))
            .child(fact_row(
                "commit",
                "Last commit",
                last_commit_words(facts.last_commit.as_ref()),
            ));
    } else {
        // A non-git folder has no branch, tree, sync, remote or commit to
        // report. Its root manifests and README are still real files, so those
        // two facts are shown and everything git-derived is left out.
        panel = panel.child(fact_row(
            "language",
            "Language / build",
            language_build_words(facts.language_build.as_ref()),
        ));
    }
    panel = panel.child(readme_fact(&facts.readme));
    panel.into_any_element()
}

/// The non-git note banner inside the facts panel.
fn facts_banner(note: &str) -> AnyElement {
    div()
        .id("flow-add-repo-non-git")
        .debug_selector(|| "flow-add-repo-non-git".into())
        .role(gpui::Role::Status)
        .aria_label(note.to_owned())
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

/// One labelled fact, with the full value available as a tooltip when the
/// panel has to truncate it.
fn fact_row(key: &'static str, label: &'static str, value: String) -> AnyElement {
    let selector = format!("flow-add-repo-fact-{key}");
    let aria_label = format!("{label}: {value}");
    let tooltip = value.clone();
    div()
        .id(SharedString::from(selector.clone()))
        .debug_selector(move || selector.clone())
        .aria_label(aria_label)
        .flex()
        .flex_col()
        .gap(px(2.))
        .min_w_0()
        .child(
            div()
                .text_size(px(theme::font_label()))
                .text_color(theme::text_muted())
                .child(label),
        )
        .child(
            div()
                .id(SharedString::from(format!(
                    "flow-add-repo-fact-{key}-value"
                )))
                .min_w_0()
                .truncate()
                .text_size(px(theme::font_sub()))
                .text_color(theme::text_dim())
                .tooltip(tooltip_text(tooltip))
                .child(value),
        )
        .into_any_element()
}

/// The README fact: an honest missing/unavailable line, or the candidate file
/// and a bounded excerpt of its real text.
fn readme_fact(readme: &Readme) -> AnyElement {
    let mut block = div()
        .id("flow-add-repo-fact-readme")
        .debug_selector(|| "flow-add-repo-fact-readme".into())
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
            block = block.child(
                div()
                    .text_size(px(theme::font_sub()))
                    .text_color(theme::text_dim())
                    .child("No README found at the repository root."),
            );
        }
        Readme::Ready { path, text } => {
            if text.trim().is_empty() {
                block = block.child(
                    div()
                        .text_size(px(theme::font_sub()))
                        .text_color(theme::text_dim())
                        .child(format!("{} is empty.", path.display())),
                );
            } else {
                let (excerpt, truncated) =
                    readme_excerpt(text, README_EXCERPT_LINES, README_EXCERPT_CHARS);
                block = block
                    .child(
                        div()
                            .font_family(theme::code_font())
                            .text_size(px(theme::font_mono_meta()))
                            .text_color(theme::text_muted())
                            .child(path.display().to_string()),
                    )
                    .child(
                        div()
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
                            .text_size(px(theme::font_sub()))
                            .text_color(theme::text_muted())
                            .child(format!("Showing the first part of {}.", path.display())),
                    );
                }
            }
        }
        Readme::Unavailable { path, problem } => {
            block = block.child(
                div()
                    .text_size(px(theme::font_sub()))
                    .line_height(relative(1.35))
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

        let mut git_facts = facts.clone();
        git_facts.is_git = true;
        assert_eq!(facts_note(&git_facts), None, "a checkout has no note");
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
        assert_eq!(remote_words(Some(&owned)), "acme/widget · github.com");
        let host_only = crate::repo_facts::parse_remote("https://github.com/acme");
        assert_eq!(remote_words(Some(&host_only)), "https://github.com/acme");

        assert_eq!(
            language_build_words(Some(&LanguageBuild {
                language: "Rust".into(),
                build: Some("Cargo".into())
            })),
            "Rust · Cargo"
        );
        assert_eq!(
            language_build_words(Some(&LanguageBuild {
                language: "JavaScript/TypeScript".into(),
                build: None
            })),
            "JavaScript/TypeScript"
        );
        assert_eq!(language_build_words(None), "Unknown");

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
            "flow-add-repo-subtitle",
            "flow-add-repo-back",
            "flow-add-repo-path",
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
        for name in [
            "flow-add-repo-fact-branch",
            "flow-add-repo-fact-tree",
            "flow-add-repo-fact-sync",
            "flow-add-repo-fact-remote",
            "flow-add-repo-fact-language",
            "flow-add-repo-fact-commit",
            "flow-add-repo-fact-readme",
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
            bounds(&mut cx, "flow-add-repo-fact-branch").is_none(),
            "a non-git folder invents no git facts"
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
    fn escape_back_and_cancel_emit_cancel_and_discard_the_form(cx: &mut TestAppContext) {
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

        // Cancel and Back are the same event with the same clearing.
        set_path(handle, &mut cx, &repo.to_string_lossy());
        settle(&mut cx);
        click(&mut cx, "flow-add-repo-cancel");
        assert_eq!(
            events(handle, &mut cx),
            vec![ReposAddEvent::Cancel, ReposAddEvent::Cancel]
        );
        assert_eq!(typed_path(handle, &mut cx), "");

        click(&mut cx, "flow-add-repo-back");
        assert_eq!(
            events(handle, &mut cx),
            vec![
                ReposAddEvent::Cancel,
                ReposAddEvent::Cancel,
                ReposAddEvent::Cancel
            ]
        );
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
