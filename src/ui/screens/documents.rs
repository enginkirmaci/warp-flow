//! The Documents tab: a run's real issue-folder documents, in the 240 file
//! list beside the document at the 760 reading measure.
//!
//! The list is the shared [`document`] reader's real folder listing, in its
//! approved order: the person's plan (`spec.md`, `tasks.md`, `issues/`), the
//! documents steps produced (`summary.md`, `review-NN.md`, anything else a step
//! wrote), the engine's record (`run.md`), the questions, what each harness
//! session said (`sessions/`) and why an attempt stopped (`repairs/`). A
//! document a step wrote is exactly the one a person goes looking for after a
//! warning, so a hardcoded subset is how it goes missing. The workflow file is
//! shown in its own rail and inputs under `attachments/` are not documents, so
//! neither appears here.
//!
//! The issue folder is the protocol (ADR-0009), so this screen is the one place
//! a person reads what the engine wrote and, while the engine is not driving,
//! edits the files the person owns. The reader is the default for every
//! document; Edit opens the family's live editor for one owner file:
//!
//! - a tab is the file's **whole text**, front matter included, so saving never
//!   rewrites a document nobody touched;
//! - the only writer is [`write_artifact`] — atomic, and refused while the
//!   engine drives the run, because it owns the folder then;
//! - an unsaved draft survives a file switch: its row keeps a mark until it is
//!   saved, cancelled or the run changes, and nothing is autosaved behind a
//!   person's back;
//! - Cancel leaves edit mode without writing and returns the reader to the
//!   file on disk; engine-owned files are always read-only.
//!
//! The folder listing, the document text and the editability rules come from
//! the shared [`document`] reader. This screen keeps only view state, the
//! reader/editor lifecycle, the draft marks and the rendering.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use gpui::prelude::*;
use gpui::{
    AnyElement, Bounds, ClipboardItem, Context, Entity, FocusHandle, FontWeight, IntoElement,
    KeyDownEvent, Pixels, Point, Render, ScrollHandle, SharedString, WeakEntity, Window, div, px,
};
use gpui_kit::TestSupportExt as _;
use warp_flow_core::artifact::Document as ArtifactDocument;
use warpui_kit_core::controls::{self, BtnKind};
use warpui_kit_core::icon;
use warpui_kit_core::motion;
use warpui_kit_core::{A11y as _, shell};
use warpui_kit_markdown::{LiveEditor, LiveEditorState};

use crate::host::Host;
use crate::theme;
use crate::ui::document::{self, Document, DocumentKind, FolderRead, ReadGeneration};
use crate::ui::window::FlowApp;

use super::{ScreenRun, placeholder, write_artifact};

/// The list's head height: "Documents" over the real document count.
const LIST_HEAD_HEIGHT: f32 = 40.;

/// One file row's height.
const FILE_ROW_HEIGHT: f32 = 58.;

/// The screen's data, as read from the folder off the render path.
#[derive(Default)]
struct Loaded {
    /// Every listed document's text as last read from disk (or written here).
    files: BTreeMap<PathBuf, String>,
    /// Edits that are not saved yet, per path.
    drafts: BTreeMap<PathBuf, String>,
}

/// Whether the folder belongs to the engine right now: this window's host is
/// driving the run, or its record says `running` (a CLI or another process
/// owns it). A paused, blocked or terminal record with no driver is editable.
fn engine_owns(run: &ScreenRun) -> bool {
    document::engine_owns(&run.run, run.driving)
}

/// The Documents tab: the issue folder's real markdown documents.
pub struct DocumentsScreen {
    host: Arc<Host>,
    run: Option<ScreenRun>,
    tabs: Vec<Document>,
    active: usize,
    loaded: Loaded,
    /// The run and document the editor currently holds, so a poll that changed
    /// nothing else does not reload it under the cursor.
    shown: Option<(PathBuf, PathBuf)>,
    /// The one document surface: read-only for the reader, writable while the
    /// active owner file is being edited. Created in render, the way the run
    /// screen's documents are, because the kit's editor state needs a `Window`.
    editor: Option<Entity<LiveEditorState>>,
    /// The owner file the user chose to edit; `None` is the reader.
    editing: Option<PathBuf>,
    /// What the last save (or copy) said, in the screen's own words.
    status: Option<String>,
    /// What went wrong, in the engine's or the filesystem's words.
    error: Option<String>,
    /// The token of the Save currently writing, while one is in flight.
    saving: Option<u64>,
    /// The monotonically increasing token handed to each Save.
    save_token: u64,
    loading: bool,
    /// The newest folder read; an older read that lands late is ignored.
    generation: ReadGeneration,
    /// The document a control or a history snapshot asked for, while the read
    /// that will hold it is still in flight.
    wanted: Option<PathBuf>,
    /// The document's scroll position, shared with the window's history.
    scroll: ScrollHandle,
    /// A scroll offset restored from history, applied once the newly selected
    /// document has laid out (the read-only renderer's height is one frame
    /// behind, and an early offset would be clamped to zero).
    restore_scroll: Option<Point<Pixels>>,
    /// The file list's own scroll position, kept across a poll.
    rail_scroll: ScrollHandle,
    /// The document list's roving cursor: the one tab stop is the list, its
    /// arrows move the cursor and Enter/Space opens the document under it.
    cursor: usize,
    rows_focus: FocusHandle,
    focus: FocusHandle,
    /// The window this screen belongs to, for selection history. Direct screen
    /// probes build the screen without one.
    flow: Option<WeakEntity<FlowApp>>,
}

impl DocumentsScreen {
    /// A screen with no run.
    pub fn new(host: Arc<Host>, cx: &mut Context<Self>) -> Self {
        Self::with(host, None, ScrollHandle::new(), cx)
    }

    /// The window's screen: it shares the reader's scroll handle and reports
    /// user selections so the window can push history and remember them.
    pub(crate) fn new_in_window(
        host: Arc<Host>,
        flow: Option<WeakEntity<FlowApp>>,
        scroll: ScrollHandle,
        cx: &mut Context<Self>,
    ) -> Self {
        Self::with(host, flow, scroll, cx)
    }

    fn with(
        host: Arc<Host>,
        flow: Option<WeakEntity<FlowApp>>,
        scroll: ScrollHandle,
        cx: &mut Context<Self>,
    ) -> Self {
        Self {
            host,
            run: None,
            tabs: Vec::new(),
            active: 0,
            loaded: Loaded::default(),
            shown: None,
            editor: None,
            editing: None,
            status: None,
            error: None,
            saving: None,
            save_token: 0,
            loading: false,
            generation: ReadGeneration::default(),
            wanted: None,
            scroll,
            restore_scroll: None,
            rail_scroll: ScrollHandle::new(),
            cursor: 0,
            rows_focus: cx.focus_handle().tab_stop(true),
            focus: cx.focus_handle(),
            flow,
        }
    }

    /// Show `run`: read the folder when it is a run this screen has not loaded,
    /// when its content changed (a new session, repair or document), or when
    /// the driving state changed the permissions.
    pub fn show(&mut self, run: ScreenRun, cx: &mut Context<Self>) {
        self.show_selected(run, None, cx);
    }

    /// Show `run` and, when the window's history named one, select `selected`
    /// (its stored document). The selection is applied without pushing history:
    /// the window owns the snapshot that asked for it.
    pub fn show_selected(
        &mut self,
        run: ScreenRun,
        selected: Option<PathBuf>,
        cx: &mut Context<Self>,
    ) {
        let same_run = self.run.as_ref().is_some_and(|shown| {
            shown.run.dir == run.run.dir && shown.run.key.repo == run.run.key.repo
        });
        let content_changed = self.run.as_ref().is_some_and(|shown| {
            shown.run.scan_stamp != run.run.scan_stamp || shown.read_only != run.read_only
        });
        let driving_changed = self
            .run
            .as_ref()
            .is_some_and(|shown| engine_owns(shown) != engine_owns(&run));
        let changing_run = !same_run;
        if changing_run {
            self.loaded = Loaded::default();
            self.tabs.clear();
            self.editor = None;
            self.shown = None;
            self.editing = None;
            self.wanted = None;
            self.status = None;
            self.error = None;
            self.active = 0;
            self.cursor = 0;
            self.rail_scroll = ScrollHandle::new();
            // A history restore may already have queued the restored reader
            // offset for this run; only a plain run change starts at the top.
            if self.restore_scroll.is_none() {
                self.scroll.set_offset(Point::default());
            }
        }
        self.run = Some(run);
        if let Some(path) = selected {
            self.wanted = Some(path);
        }
        if changing_run || driving_changed || content_changed {
            // Enforce the permission the new reading carries before the async
            // reload lands, so a driving engine never leaves an open editor.
            let engine = self.run.as_ref().is_some_and(engine_owns);
            let active_editable = self
                .tabs
                .get(self.active)
                .is_some_and(|tab| tab.edit_permission(engine).is_ok());
            if engine || !active_editable {
                self.editing = None;
            }
            self.load(cx);
            return;
        }
        self.apply_wanted(cx);
    }

    /// Read the folder on the background executor and adopt the documents.
    fn load(&mut self, cx: &mut Context<Self>) {
        let Some(run) = self.run.clone() else {
            return;
        };
        let issue = run.issue().to_path_buf();
        let token = self.generation.begin();
        self.loading = true;
        cx.notify();
        cx.spawn(async move |this, cx| {
            let read = cx
                .background_executor()
                .spawn(async move { document::read_folder(&issue) })
                .await;
            let _ = this.update(cx, |this, cx| {
                if this.generation.is_current(token) {
                    this.adopt(read, cx);
                }
            });
        })
        .detach();
    }

    fn adopt(&mut self, read: FolderRead, cx: &mut Context<Self>) {
        self.loading = false;
        self.error = read.error.clone();
        self.commit_editor(cx);
        let previous_files = self.loaded.files.clone();
        let previous_active = self.tabs.get(self.active).map(|tab| tab.path.clone());
        let tabs = read.files;
        let files: BTreeMap<PathBuf, String> = tabs
            .iter()
            .map(|tab| (tab.path.clone(), tab.text.clone()))
            .collect();
        let drafts = std::mem::take(&mut self.loaded.drafts);
        self.loaded.files = files;
        self.loaded.drafts = drafts;
        self.tabs = tabs;

        // The pending reveal wins, then the document the screen showed, then
        // the first real one. A missing request falls back to the first entry
        // when there is one; a read that has not landed keeps it while loading
        // (handled by `apply_wanted`).
        let wanted = self.wanted.take();
        let target = wanted
            .as_ref()
            .and_then(|path| self.tabs.iter().position(|tab| &tab.path == path))
            .or_else(|| {
                if wanted.is_some() {
                    (!self.tabs.is_empty()).then_some(0)
                } else {
                    previous_active
                        .as_ref()
                        .and_then(|path| self.tabs.iter().position(|tab| &tab.path == path))
                        .or_else(|| (!self.tabs.is_empty()).then_some(0))
                }
            });
        self.active = target.unwrap_or(0);
        self.cursor = self.active.min(self.tabs.len().saturating_sub(1));
        let engine = self.run.as_ref().is_some_and(engine_owns);
        let active_path = self.tabs.get(self.active).map(|tab| tab.path.clone());
        let can_edit = self
            .tabs
            .get(self.active)
            .is_some_and(|tab| tab.edit_permission(engine).is_ok());
        let was_editing = self.editing.take();
        self.editing = match (&active_path, can_edit) {
            (Some(path), true)
                if was_editing.as_ref() == Some(path) || self.loaded.drafts.contains_key(path) =>
            {
                Some(path.clone())
            }
            _ => None,
        };
        // Keep the open editor (and its cursor, selection and undo history)
        // when it is still showing the active document and either the loaded
        // baseline is unchanged or an unsaved local draft is in the buffer.
        let keep = match (&self.shown, &self.editor, &active_path) {
            (Some((shown_dir, shown_path)), Some(editor), Some(new_path)) => {
                let same_document = shown_path == new_path
                    && self
                        .run
                        .as_ref()
                        .is_some_and(|run| &run.run.dir == shown_dir);
                let old_text = previous_files.get(shown_path);
                let new_text = self.loaded.files.get(shown_path);
                let editor_value = editor.read(cx).value().to_string();
                keep_editor_on_adopt(
                    same_document,
                    old_text.map(String::as_str),
                    new_text.map(String::as_str),
                    &editor_value,
                )
            }
            _ => false,
        };
        if !keep {
            self.editor = None;
            self.shown = None;
        }
        if let Some(path) = active_path {
            self.notify_resolved(path, cx);
        }
        cx.notify();
    }

    /// Select the document a reveal or a history snapshot asked for, once the
    /// folder read holds it. A still-loading read keeps the request.
    fn apply_wanted(&mut self, cx: &mut Context<Self>) {
        let Some(path) = self.wanted.clone() else {
            return;
        };
        if let Some(index) = self.tabs.iter().position(|tab| tab.path == path) {
            self.wanted = None;
            self.switch_to(index, false, cx);
        } else if self.loading {
            // keep the request until the read that will hold it lands
        } else {
            self.wanted = None;
            if !self.tabs.is_empty() {
                self.switch_to(0, false, cx);
            }
        }
    }

    /// Open one document from a control that names a file.
    ///
    /// The window asks for this when a control names a file; the screen keeps
    /// the request until its folder read has the document, so an in-flight
    /// load does not drop it. The window owns the history step.
    pub fn reveal(&mut self, path: PathBuf, cx: &mut Context<Self>) {
        self.wanted = Some(path);
        self.restore_scroll = None;
        self.scroll.set_offset(Point::default());
        self.apply_wanted(cx);
    }

    /// Switch documents, keeping the outgoing draft and choosing whether the
    /// new one reopens in edit mode (a draft exists and edits are permitted).
    fn switch_to(&mut self, index: usize, user: bool, cx: &mut Context<Self>) {
        if index >= self.tabs.len() || index == self.active {
            return;
        }
        self.commit_editor(cx);
        self.editor = None;
        self.shown = None;
        self.active = index;
        self.cursor = index;
        self.status = None;
        self.error = None;
        let engine = self.run.as_ref().is_some_and(engine_owns);
        let tab = self.tabs.get(index).cloned();
        let path = tab.as_ref().map(|tab| tab.path.clone());
        self.editing = match (path.as_ref(), tab.as_ref()) {
            (Some(path), Some(tab))
                if tab.edit_permission(engine).is_ok() && self.loaded.drafts.contains_key(path) =>
            {
                Some(path.clone())
            }
            _ => None,
        };
        if user && let Some(path) = path {
            self.notify_selected(path, cx);
        }
        cx.notify();
    }

    /// A user selected a document: the window pushes history and remembers it.
    fn notify_selected(&self, path: PathBuf, cx: &mut Context<Self>) {
        if let Some(flow) = self.flow.clone() {
            let _ = flow.update(cx, |app, cx| app.document_selected(path, cx));
        }
    }

    /// The reader resolved its document (fallback or reveal): remember it in
    /// the window without pushing history.
    fn notify_resolved(&self, path: PathBuf, cx: &mut Context<Self>) {
        if let Some(flow) = self.flow.clone() {
            let _ = flow.update(cx, |app, cx| app.document_resolved(path, cx));
        }
    }

    /// Keep the outgoing editor's text as its per-file draft: unsaved text is
    /// never dropped by a switch, and clean text is not mistaken for a draft.
    fn commit_editor(&mut self, cx: &mut Context<Self>) {
        let Some((_, previous)) = self.shown.clone() else {
            return;
        };
        let Some(editor) = self.editor.clone() else {
            return;
        };
        let value = editor.read(cx).value().to_string();
        match self.loaded.files.get(&previous) {
            Some(file) if file == &value => {
                self.loaded.drafts.remove(&previous);
            }
            Some(_) => {
                self.loaded.drafts.insert(previous, value);
            }
            None if !value.is_empty() => {
                self.loaded.drafts.insert(previous, value);
            }
            None => {}
        }
    }

    /// The editor for the active document, created on first render and kept
    /// while its path and editability stay unchanged. The reader's surface is
    /// the same entity in read-only mode; Edit turns it writable.
    fn ensure_editor(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<Entity<LiveEditorState>> {
        let run = self.run.clone()?;
        let tab = self.tabs.get(self.active)?.clone();
        let key = (run.run.dir.clone(), tab.path.clone());
        // Every issue-folder document resolves relative links from the issue
        // root, so `attachments/<name>` works in the spec and in a task file
        // that carries the same sentence.
        let base_dir = Some(run.run.dir.clone());
        let engine = engine_owns(&run);
        let can_edit = tab.edit_permission(engine).is_ok();
        let editing = can_edit && self.editing.as_ref() == Some(&tab.path);
        if self.editing.is_some() && !editing {
            // The engine took ownership or another document became active.
            self.editing = None;
        }
        if self.shown.as_ref() == Some(&key)
            && let Some(editor) = self.editor.clone()
        {
            editor.update(cx, |state, cx| {
                state.set_read_only(!editing, cx);
                state.set_base_dir(base_dir, cx);
            });
            return Some(editor);
        }
        self.commit_editor(cx);
        let text = self
            .loaded
            .drafts
            .get(&tab.path)
            .cloned()
            .or_else(|| self.loaded.files.get(&tab.path).cloned())
            .unwrap_or_default();
        let editor = cx.new(|cx| {
            let mut state = LiveEditorState::new(window, cx);
            state.set_read_only(!editing, cx);
            state.set_base_dir(base_dir, cx);
            state.set_value(SharedString::from(text), window, cx);
            state
        });
        cx.observe(&editor, |_, _, cx| cx.notify()).detach();
        self.editor = Some(editor.clone());
        self.shown = Some(key);
        Some(editor)
    }

    /// A user selected a row: the outgoing draft is kept, the new document is
    /// shown, the reader returns to the top and the window pushes one history
    /// step (after capturing the outgoing scroll offset).
    fn select(&mut self, index: usize, cx: &mut Context<Self>) {
        if index == self.active || index >= self.tabs.len() {
            if index < self.tabs.len() {
                self.cursor = index;
            }
            return;
        }
        self.switch_to(index, true, cx);
        self.restore_scroll = None;
        self.scroll.set_offset(Point::default());
        cx.notify();
    }

    /// Ask the reader to restore a scroll offset from the window's history.
    pub(crate) fn queue_scroll_restore(&mut self, offset: Point<Pixels>, cx: &mut Context<Self>) {
        self.restore_scroll = Some(offset);
        cx.notify();
    }

    /// Edit the active owner file: only when `edit_permission` allows it.
    fn start_edit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(run) = self.run.clone() else {
            return;
        };
        let Some(tab) = self.tabs.get(self.active).cloned() else {
            return;
        };
        if tab.edit_permission(engine_owns(&run)).is_err() {
            return;
        }
        self.editing = Some(tab.path.clone());
        if let Some(editor) = self.editor.clone() {
            editor.update(cx, |state, cx| {
                state.set_read_only(false, cx);
                state.focus(window, cx);
            });
        }
        self.status = None;
        self.error = None;
        cx.notify();
    }

    /// Leave edit mode without writing, discarding the active draft.
    fn cancel(&mut self, cx: &mut Context<Self>) {
        let Some(path) = self.tabs.get(self.active).map(|tab| tab.path.clone()) else {
            return;
        };
        self.loaded.drafts.remove(&path);
        self.editing = None;
        self.editor = None;
        self.shown = None;
        self.status = None;
        self.error = None;
        cx.notify();
    }

    /// Put the active document on the clipboard.
    fn copy(&mut self, cx: &mut Context<Self>) {
        let Some(path) = self.tabs.get(self.active).map(|tab| tab.path.clone()) else {
            return;
        };
        let text = self
            .editor
            .as_ref()
            .map(|editor| editor.read(cx).value().to_string())
            .or_else(|| self.loaded.files.get(&path).cloned())
            .unwrap_or_default();
        if text.is_empty() {
            self.status = None;
            self.error = Some(format!("{} has nothing to copy yet.", file_name(&path)));
        } else {
            cx.write_to_clipboard(ClipboardItem::new_string(text));
            self.status = Some(format!("Copied {}", file_name(&path)));
            self.error = None;
        }
        cx.notify();
    }

    /// The one write: the active document's text, through the screen seam.
    fn save(&mut self, cx: &mut Context<Self>) {
        if self.saving.is_some() {
            return;
        }
        let Some(run) = self.run.clone() else {
            return;
        };
        let Some(tab) = self.tabs.get(self.active).cloned() else {
            return;
        };
        if self.editing.as_ref() != Some(&tab.path)
            || tab.edit_permission(engine_owns(&run)).is_err()
        {
            return;
        }
        let Some(editor) = self.editor.clone() else {
            return;
        };
        let path = tab.path.clone();
        let text = editor.read(cx).value().to_string();
        let saved_path = path.clone();
        let run_dir = run.run.dir.clone();
        let store_run = Arc::clone(&run.run);
        let host = Arc::clone(&self.host);
        self.save_token = self.save_token.wrapping_add(1);
        let token = self.save_token;
        self.saving = Some(token);
        self.status = None;
        self.error = None;
        cx.notify();
        cx.spawn(async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(
                    async move { write_artifact(&host, &store_run, &path, &text).map(|()| text) },
                )
                .await;
            let _ = this.update(cx, |this, cx| {
                if this.saving != Some(token) {
                    return;
                }
                this.saving = None;
                let same_run = this
                    .run
                    .as_ref()
                    .is_some_and(|shown| shown.run.dir == run_dir);
                let active_matches = same_run
                    && this
                        .tabs
                        .get(this.active)
                        .is_some_and(|tab| tab.path == saved_path);
                match result {
                    Ok(text) => {
                        if same_run {
                            this.loaded.files.insert(saved_path.clone(), text.clone());
                            if this
                                .loaded
                                .drafts
                                .get(&saved_path)
                                .is_some_and(|draft| draft == &text)
                            {
                                this.loaded.drafts.remove(&saved_path);
                            }
                        }
                        if active_matches {
                            this.status = Some(format!("Saved {}", now_word()));
                            this.error = None;
                        }
                    }
                    Err(error) => {
                        if active_matches {
                            this.error = Some(error);
                        }
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// The active document is dirty: its text differs from what is on disk.
    fn dirty(&self, cx: &Context<Self>) -> bool {
        let Some(path) = self.tabs.get(self.active).map(|tab| tab.path.clone()) else {
            return false;
        };
        let Some(editor) = self.editor.as_ref() else {
            return false;
        };
        match self.loaded.files.get(&path) {
            Some(file) => editor.read(cx).value().as_ref() != file,
            None => !editor.read(cx).value().is_empty(),
        }
    }

    /// Whether a document holds an unsaved draft, for the row marks.
    fn drafted(&self, tab: &Document) -> bool {
        self.loaded
            .drafts
            .get(&tab.path)
            .is_some_and(|draft| self.loaded.files.get(&tab.path) != Some(draft))
    }

    // ---- rendering ---------------------------------------------------------

    /// The 240 document list: a 40 head with the real count, then one 58 row
    /// per real issue-folder document.
    fn render_list(&self, cx: &mut Context<Self>) -> AnyElement {
        let count = crate::ui::plural(self.tabs.len(), "document");
        let mut rows = div()
            .id("flow-documents-list")
            .debug_selector(|| "flow-documents-rows".into())
            .flex()
            .flex_col()
            .w_full()
            .track_focus(&self.rows_focus)
            .tab_index(0)
            .focus_visible(|style| style.bg(theme::panel()))
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, _, cx| {
                let len = this.tabs.len();
                if len == 0 {
                    return;
                }
                let key = event.keystroke.key.as_str();
                let cursor = this.cursor.min(len - 1);
                let next = match key {
                    "down" | "right" => Some((cursor + 1).min(len - 1)),
                    "up" | "left" => Some(cursor.saturating_sub(1)),
                    "home" => Some(0),
                    "end" => Some(len - 1),
                    _ => None,
                };
                if let Some(next) = next {
                    if next != this.cursor {
                        this.cursor = next;
                        cx.notify();
                    }
                    cx.stop_propagation();
                    return;
                }
                if matches!(key, "enter" | "space" | " ") {
                    this.select(cursor, cx);
                    cx.stop_propagation();
                }
            }));
        for (index, tab) in self.tabs.iter().enumerate() {
            rows = rows.child(self.render_row(index, tab, cx));
        }
        div()
            .id("flow-documents-rail")
            .debug_selector(|| "flow-documents-rail".into())
            .flex_shrink_0()
            .w(px(theme::scaled(theme::ARTIFACTS_RAIL_WIDTH)))
            .h_full()
            .flex()
            .flex_col()
            .bg(theme::surface())
            .border_r_1()
            .border_color(theme::hairline())
            .child(
                div()
                    .flex_shrink_0()
                    .h(px(theme::scaled(LIST_HEAD_HEIGHT)))
                    .px(px(16.))
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .border_b_1()
                    .border_color(theme::hairline())
                    .child(
                        div()
                            .debug_selector(|| "flow-documents-title".into())
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_size(px(theme::font_body()))
                            .text_color(theme::text())
                            .child("Documents"),
                    )
                    .child(
                        div()
                            .id("flow-documents-count")
                            .debug_selector(|| "flow-documents-count".into())
                            .role(gpui::Role::Status)
                            .aria_label(count.clone())
                            .test_support()
                            .flex_shrink_0()
                            .text_size(px(theme::font_row_meta()))
                            .text_color(theme::text_muted())
                            .child(count),
                    ),
            )
            .child(
                div()
                    .id("flow-documents-tabs")
                    .debug_selector(|| "flow-documents-tabs".into())
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .track_scroll(&self.rail_scroll)
                    .child(rows),
            )
            .into_any_element()
    }

    /// One document row: its relative path, the open question's state tag, its
    /// one-line meaning and a draft mark while unsaved text is kept.
    fn render_row(&self, index: usize, tab: &Document, cx: &mut Context<Self>) -> AnyElement {
        let selected = index == self.active;
        let is_cursor = index == self.cursor;
        let drafted = self.drafted(tab);
        let state = question_state(tab);
        let description = format!("{} · {}", tab.label, tab.description);
        let a11y = match &state {
            Some(state) => format!("{}: {description} ({state})", tab.relative),
            None => format!("{}: {description}", tab.relative),
        };
        let selector = format!("flow-document-tab-{index}");
        let state_selector = format!("flow-document-state-{index}");
        let draft_selector = format!("flow-document-draft-{index}");
        let ink = if selected {
            theme::accent_ink()
        } else {
            theme::text_muted()
        };
        div()
            .id(SharedString::from(selector.clone()))
            .debug_selector(move || selector.clone())
            .a11y_tab(a11y, selected)
            .test_support()
            .cursor_pointer()
            .w_full()
            .h(px(theme::scaled(FILE_ROW_HEIGHT)))
            .pl(px(13.))
            .pr(px(10.))
            .py(px(8.))
            .flex()
            .items_center()
            .gap(px(10.))
            .border_l_3()
            .border_color(if selected {
                theme::accent()
            } else {
                theme::surface()
            })
            .when(selected, |row| row.bg(theme::raised()))
            .when(is_cursor && !selected, |row| row.bg(theme::panel()))
            .when(!selected, |row| row.hover(|style| style.bg(theme::panel())))
            .focus_visible(|style| style.bg(theme::raised()))
            .on_click(cx.listener(move |this, _, window, cx| {
                this.cursor = index;
                window.focus(&this.rows_focus, cx);
                this.select(index, cx);
            }))
            .child(icon("icons/icon-file.svg", px(theme::icon_tiny()), ink))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .min_w_0()
                    .flex_1()
                    .gap(px(2.))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(6.))
                            .child(
                                div()
                                    .min_w_0()
                                    .truncate()
                                    .font_family(theme::code_font())
                                    .text_size(px(theme::font_mono_meta()))
                                    .text_color(if selected {
                                        theme::text()
                                    } else {
                                        theme::text_dim()
                                    })
                                    .child(tab.relative.clone()),
                            )
                            .when_some(state, |row, state| {
                                row.child(
                                    div()
                                        .debug_selector(move || state_selector.clone())
                                        .flex_shrink_0()
                                        .child(crate::ui::window::tag(state)),
                                )
                            })
                            .when(drafted, |row| {
                                row.child(
                                    div()
                                        .debug_selector(move || draft_selector.clone())
                                        .size(px(5.))
                                        .rounded_full()
                                        .bg(theme::accent())
                                        .flex_shrink_0(),
                                )
                            }),
                    )
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .text_size(px(theme::font_row_meta()))
                            .text_color(theme::text_dim())
                            .child(description),
                    ),
            )
            .into_any_element()
    }

    /// The document's head: the file at 15/600 with Copy and the read-only/Edit
    /// affordance, then `.scratch/<id>/<relative>`, the meaning and ownership.
    fn render_doc_head(
        &self,
        run: &ScreenRun,
        tab: &Document,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let name = file_name(&tab.path);
        let folder = folder_label(run);
        let relative = format!("{folder}/{}", tab.relative);
        let can_edit = tab.edit_permission(engine_owns(run)).is_ok();
        let editing = self.editing.as_ref() == Some(&tab.path);
        let owner = if tab.editable {
            "the engine is the only writer while it drives"
        } else {
            "the engine writes this file"
        };
        let mut head_row = div()
            .flex()
            .items_center()
            .gap(px(10.))
            .child(
                div()
                    .debug_selector(|| "flow-documents-file-name".into())
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .text_size(px(theme::font_name()))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(theme::text())
                    .child(name),
            )
            .child(self.render_copy_button(cx));
        if can_edit && !editing {
            head_row = head_row.child(self.render_edit_button(cx));
        }
        if !can_edit {
            head_row = head_row.child(
                div()
                    .debug_selector(|| "flow-documents-read-only".into())
                    .flex_shrink_0()
                    .child(crate::ui::window::tag("Read-only".to_owned())),
            );
        }
        div()
            .flex_shrink_0()
            .flex()
            .flex_col()
            .gap(px(4.))
            .px(px(theme::scaled(shell::DETAIL_PADDING)))
            .pt(px(16.))
            .pb(px(12.))
            .border_b_1()
            .border_color(theme::hairline())
            .child(head_row)
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap(px(6.))
                    .text_size(px(theme::font_sub()))
                    .text_color(theme::text_muted())
                    .child(
                        div()
                            .debug_selector(|| "flow-documents-path".into())
                            .font_family(theme::code_font())
                            .child(relative),
                    )
                    .child(div().text_color(theme::line_strong()).child("·"))
                    .child(
                        div()
                            .text_color(theme::text_dim())
                            .child(tab.description.clone()),
                    )
                    .child(div().text_color(theme::line_strong()).child("·"))
                    .child(div().child(owner)),
            )
            .into_any_element()
    }

    /// Copy, the head's one reading action.
    fn render_copy_button(&self, cx: &mut Context<Self>) -> AnyElement {
        div()
            .id("flow-documents-copy")
            .debug_selector(|| "flow-documents-copy".into())
            .a11y_button("Copy the document")
            .flex_shrink_0()
            .cursor_pointer()
            .flex()
            .items_center()
            .gap(px(6.))
            .h(px(26.))
            .px(px(8.))
            .rounded(px(6.))
            .text_size(px(theme::font_control()))
            .text_color(theme::accent_ink())
            .hover(|style| style.bg(theme::raised()))
            .on_click(cx.listener(|this, _, _, cx| this.copy(cx)))
            .child(icon(
                "icons/icon-copy.svg",
                px(theme::icon_small()),
                theme::accent_ink(),
            ))
            .child("Copy")
            .into_any_element()
    }

    /// Edit: only owner files while the engine is idle offer it.
    fn render_edit_button(&self, cx: &mut Context<Self>) -> AnyElement {
        div()
            .debug_selector(|| "flow-documents-edit".into())
            .flex_shrink_0()
            .child(controls::button(
                "flow-documents-edit-button",
                "Edit",
                BtnKind::Chip,
                theme::accent(),
                theme::font_control(),
                true,
                cx.listener(|this, _, window, cx| this.start_edit(window, cx)),
            ))
            .into_any_element()
    }

    /// The line under the head: the draft, the write, Cancel, the save note,
    /// the refusal, and the read-only reason when there is one. `None` when the
    /// line would be empty, so the document starts directly under the head.
    fn render_actions(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let mut row = div()
            .id("flow-documents-actions")
            .debug_selector(|| "flow-documents-actions".into())
            .flex_shrink_0()
            .flex()
            .items_center()
            .flex_wrap()
            .gap(px(8.))
            .min_h(px(26.))
            .px(px(theme::scaled(shell::DETAIL_PADDING)))
            .pt(px(8.));
        let mut any = false;
        let engine = self.run.as_ref().is_some_and(engine_owns);
        let active = self.tabs.get(self.active);
        let can_edit = active.is_some_and(|tab| tab.edit_permission(engine).is_ok());
        let editing =
            active.is_some_and(|tab| can_edit && self.editing.as_ref() == Some(&tab.path));
        let dirty = self.dirty(cx);
        if dirty && let Some(path) = active.map(|tab| tab.path.clone()) {
            any = true;
            row = row.child(
                div()
                    .debug_selector(|| "flow-documents-dirty".into())
                    .text_size(px(theme::font_sub()))
                    .text_color(theme::text_muted())
                    .child(format!("unsaved · {}", file_name(&path))),
            );
            if editing {
                row = row.child(
                    // the kit's button takes an element id, not a debug selector, so
                    // the named wrapper is what a probe clicks
                    div()
                        .debug_selector(|| "flow-documents-save".into())
                        .child(controls::button(
                            "flow-documents-save-button",
                            "Save",
                            BtnKind::Primary(theme::on_accent()),
                            theme::accent(),
                            theme::font_control(),
                            self.saving.is_none(),
                            cx.listener(|this, _, _, cx| this.save(cx)),
                        )),
                );
            }
        }
        if editing {
            any = true;
            row = row.child(
                div()
                    .debug_selector(|| "flow-documents-cancel".into())
                    .child(controls::button(
                        "flow-documents-cancel-button",
                        "Cancel",
                        BtnKind::Chip,
                        theme::accent(),
                        theme::font_control(),
                        true,
                        cx.listener(|this, _, _, cx| this.cancel(cx)),
                    )),
            );
        }
        if let Some(status) = &self.status {
            any = true;
            row = row.child(
                div()
                    .debug_selector(|| "flow-documents-status".into())
                    .text_size(px(theme::font_sub()))
                    .text_color(theme::ADD)
                    .child(status.clone()),
            );
        }
        if let Some(error) = &self.error {
            any = true;
            row = row.child(
                div()
                    .id("flow-documents-error")
                    .debug_selector(|| "flow-documents-error".into())
                    .role(gpui::Role::Status)
                    .aria_label(error.clone())
                    .test_support()
                    .font_family(theme::code_font())
                    .text_size(px(theme::font_mono_meta()))
                    .text_color(theme::DANGER)
                    .child(error.clone()),
            );
        }
        if let Some(note) = self.lock_note() {
            any = true;
            row = row.child(
                div()
                    .id("flow-documents-lock")
                    .debug_selector(|| "flow-documents-lock".into())
                    .role(gpui::Role::Status)
                    .aria_label(note)
                    .test_support()
                    .text_size(px(theme::font_sub()))
                    .text_color(theme::text_dim())
                    .child(note),
            );
        }
        if self.loading {
            any = true;
            row = row.child(
                div()
                    .debug_selector(|| "flow-documents-loading".into())
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .child(motion::spinner(
                        "flow-documents-spinner",
                        "icons/icon-spinner.svg",
                        px(theme::icon_tiny()),
                        theme::accent_ink(),
                    ))
                    .child(
                        div()
                            .text_size(px(theme::font_sub()))
                            .text_color(theme::text_muted())
                            .child("Reading the issue folder…"),
                    ),
            );
        }
        any.then(|| row.into_any_element())
    }

    /// Why the open document cannot be edited right now, in one line.
    fn lock_note(&self) -> Option<&'static str> {
        let tab = self.tabs.get(self.active)?;
        tab.lock_note_for(self.run.as_ref().is_some_and(engine_owns))
    }

    /// The document body: the family's markdown renderer by default, the live
    /// editor while editing an owner file the engine lets the person write.
    fn render_body(
        &mut self,
        tab: &Document,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let engine = self.run.as_ref().is_some_and(engine_owns);
        let editing =
            tab.edit_permission(engine).is_ok() && self.editing.as_ref() == Some(&tab.path);
        let path = tab.path.clone();
        let editor = self.ensure_editor(window, cx);
        if let Some(offset) = self.restore_scroll {
            let ready = editing
                || offset == Point::default()
                || editor
                    .as_ref()
                    .is_some_and(|editor| editor.read(cx).content_height() > 1.);
            if ready {
                self.restore_scroll = None;
                self.scroll.set_offset(offset);
            }
        }
        let content = if editing {
            match editor.as_ref() {
                Some(editor) => LiveEditor::new(editor)
                    .aria_label(SharedString::from(format!("{} contents", file_name(&path))))
                    .text_size(px(theme::font_body()))
                    .surface(theme::surface())
                    .into_any_element(),
                None => note_line("There is nothing to read yet."),
            }
        } else {
            match editor.as_ref() {
                Some(editor) => warpui_kit_markdown::render_read_only_document(editor, cx),
                None => note_line("There is nothing to read yet."),
            }
        };
        // The editable editor fills a sized parent and scrolls its own text;
        // a read-only document is content-sized and the body's scroller moves
        // it. So the 760 measure wrapper takes the height only in edit mode.
        let measure = div()
            .debug_selector(|| "flow-documents-measure".into())
            .w_full()
            .max_w(px(theme::scaled(shell::READING_WIDTH)));
        let measure = if editing {
            measure.h_full().child(content)
        } else {
            measure.flex().flex_col().child(content)
        };
        div()
            .id("flow-documents-body")
            .debug_selector(|| "flow-documents-body".into())
            .flex_1()
            .min_h_0()
            .w_full()
            .overflow_y_scroll()
            .track_scroll(&self.scroll)
            .p(px(theme::scaled(20.)))
            .px(px(theme::scaled(shell::DETAIL_PADDING)))
            .pb(px(theme::scaled(28.)))
            .child(measure)
            .into_any_element()
    }

    /// The no-document state: what is true and what writes the folder next.
    fn render_empty(&self, cx: &mut Context<Self>) -> AnyElement {
        let title = if self.error.is_some() {
            "Could not read the issue folder"
        } else {
            "No documents yet"
        };
        let body = if self.error.is_some() {
            "The read error is named above; no document is invented in its place."
        } else {
            "The engine writes the issue's real documents when the run is triaged, \
             then spec.md, the task files and run.md as steps run. They appear here \
             as soon as they exist."
        };
        let mut column = div()
            .flex()
            .flex_col()
            .items_center()
            .gap(px(8.))
            .max_w(px(theme::scaled(440.)))
            .child(icon(
                "icons/icon-file.svg",
                px(theme::scaled(28.)),
                theme::text_muted(),
            ))
            .child(
                div()
                    .text_size(px(theme::font_heading()))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(theme::text())
                    .child(title),
            )
            .child(
                div()
                    .text_center()
                    .text_size(px(theme::font_sub()))
                    .text_color(theme::text_dim())
                    .child(body),
            );
        if self.loading {
            column = column.child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .child(motion::spinner(
                        "flow-documents-empty-spinner",
                        "icons/icon-spinner.svg",
                        px(theme::icon_tiny()),
                        theme::accent_ink(),
                    ))
                    .child(
                        div()
                            .text_size(px(theme::font_sub()))
                            .text_color(theme::text_muted())
                            .child("Reading the issue folder…"),
                    ),
            );
        }
        div()
            .id("flow-documents-empty")
            .debug_selector(|| "flow-documents-empty".into())
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .items_center()
            .justify_center()
            .p(px(theme::scaled(24.)))
            .on_click(cx.listener(|this, _, window, cx| {
                window.focus(&this.focus, cx);
            }))
            .child(column)
            .into_any_element()
    }
}

impl DocumentsScreen {
    /// The document surface, for a probe that needs to type into it.
    #[doc(hidden)]
    pub fn editor_for_probe(&self) -> Option<Entity<LiveEditorState>> {
        self.editor.clone()
    }

    /// The active document's path relative to the issue folder, for a probe.
    #[doc(hidden)]
    pub fn active_document_for_probe(&self) -> Option<String> {
        self.tabs.get(self.active).map(|tab| tab.relative.clone())
    }

    /// Every listed document's relative path, in list order, for a probe.
    #[doc(hidden)]
    pub fn documents_for_probe(&self) -> Vec<String> {
        self.tabs.iter().map(|tab| tab.relative.clone()).collect()
    }

    /// The reader's scroll offset and viewport, for the history probe.
    #[doc(hidden)]
    pub fn scroll_for_probe(&self) -> (Point<Pixels>, Bounds<Pixels>) {
        (self.scroll.offset(), self.scroll.bounds())
    }

    /// The document list's roving focus handle, for the keyboard probe.
    #[doc(hidden)]
    pub fn rows_focus_handle(&self) -> FocusHandle {
        self.rows_focus.clone()
    }

    /// The document under the list's roving cursor, for the keyboard probe.
    #[doc(hidden)]
    pub fn cursor_document_for_probe(&self) -> Option<String> {
        self.tabs.get(self.cursor).map(|tab| tab.relative.clone())
    }
}

impl Render for DocumentsScreen {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let Some(run) = self.run.clone() else {
            return placeholder("documents").into_any_element();
        };
        let Some(tab) = self.tabs.get(self.active).cloned() else {
            let list = self.render_list(cx);
            return div()
                .id("flow-screen-documents")
                .debug_selector(|| "flow-screen-documents".into())
                .flex()
                .flex_1()
                .min_w_0()
                .h_full()
                .bg(theme::surface())
                .track_focus(&self.focus)
                .child(list)
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .flex_1()
                        .min_w_0()
                        .min_h_0()
                        .h_full()
                        .children(self.render_actions(cx))
                        .child(self.render_empty(cx)),
                )
                .into_any_element();
        };
        let list = self.render_list(cx);
        let body = self.render_body(&tab, window, cx);
        let head = self.render_doc_head(&run, &tab, cx);
        let actions = self.render_actions(cx);
        div()
            .id("flow-screen-documents")
            .debug_selector(|| "flow-screen-documents".into())
            .flex()
            .flex_1()
            .min_w_0()
            .min_h_0()
            .h_full()
            .bg(theme::surface())
            .track_focus(&self.focus)
            .child(list)
            .child(
                div()
                    .flex()
                    .flex_col()
                    .flex_1()
                    .min_w_0()
                    .min_h_0()
                    .h_full()
                    .child(head)
                    .children(actions)
                    .child(body),
            )
            .into_any_element()
    }
}

/// The state an open question carries in its front matter, for its row tag.
fn question_state(document: &Document) -> Option<String> {
    if document.kind != DocumentKind::Question {
        return None;
    }
    let parsed = ArtifactDocument::parse(&document.text).ok()?;
    let state = parsed.front.get("state")?.trim();
    (!state.is_empty()).then(|| state.to_owned())
}

/// The folder as the reader's head names it: `.scratch/<run-id>`.
fn folder_label(run: &ScreenRun) -> String {
    let name = run
        .issue()
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| run.issue().display().to_string());
    let parent = run
        .issue()
        .parent()
        .and_then(|parent| parent.file_name())
        .map(|name| name.to_string_lossy().into_owned());
    match parent.as_deref() {
        Some(".scratch") => format!(".scratch/{name}"),
        _ => name,
    }
}

/// The last path segment.
fn file_name(path: &Path) -> String {
    path.file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| path.display().to_string())
}

/// The clock, for the save line: `14:03`.
fn now_word() -> String {
    crate::ui::run_timing::local_clock(std::time::SystemTime::now())
        .chars()
        .take(5)
        .collect()
}

/// Whether a folder scan's `adopt` keeps the open editor instead of rebuilding
/// it: the active document is still the one in the editor and either its
/// loaded text did not change or the buffer holds unsaved local edits that a
/// rebuild would discard.
fn keep_editor_on_adopt(
    same_document: bool,
    old_baseline: Option<&str>,
    new_baseline: Option<&str>,
    editor_value: &str,
) -> bool {
    if !same_document {
        return false;
    }
    old_baseline == new_baseline || editor_value != old_baseline.unwrap_or("")
}

/// A quiet one-line note.
fn note_line(text: &'static str) -> AnyElement {
    div()
        .text_size(px(theme::font_meta()))
        .text_color(theme::text_dim())
        .child(text)
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn now_word_is_local_hh_mm() {
        let word = now_word();
        assert_eq!(word.len(), 5, "HH:MM is five characters: {word}");
        assert_eq!(
            word.as_bytes()[2],
            b':',
            "colon separates hours and minutes"
        );
        assert!(word[..2].bytes().all(|b| b.is_ascii_digit()));
        assert!(word[3..].bytes().all(|b| b.is_ascii_digit()));
    }

    #[test]
    fn adopt_keeps_editor_for_same_baseline_or_local_draft_only() {
        // Same path, unchanged baseline, clean buffer: keep (cursor/undo stay).
        assert!(keep_editor_on_adopt(
            true,
            Some("base"),
            Some("base"),
            "base"
        ));
        // Same path, unchanged baseline, dirty local draft: keep draft.
        assert!(keep_editor_on_adopt(
            true,
            Some("base"),
            Some("base"),
            "draft"
        ));
        // Switched document (different active path from shown editor): rebuild.
        assert!(!keep_editor_on_adopt(
            false,
            Some("base"),
            Some("base"),
            "draft"
        ));
        // Same path, baseline changed externally, no local draft: rebuild so
        // the new disk text is shown.
        assert!(!keep_editor_on_adopt(
            true,
            Some("base"),
            Some("external"),
            "base"
        ));
        // Same path, baseline changed externally, local draft open: preserve
        // the person's draft rather than clobbering it.
        assert!(keep_editor_on_adopt(
            true,
            Some("base"),
            Some("external"),
            "draft"
        ));
    }
}
