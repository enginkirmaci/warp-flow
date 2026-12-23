//! The shared issue-folder reader for Documents and the Run brief.
//!
//! [`read_folder`] lists the real markdown files under an issue folder in one
//! deterministic order: `spec.md`, `tasks.md`, the task files under `issues/`,
//! the top-level documents steps produced, `run.md`, the questions, the
//! harness sessions and the repairs. Every entry is a file on disk; an absent
//! file is not invented, and a file a step wrote that this build does not
//! recognize is a produced document rather than dropped. The workflow file
//! (`workflow.toml`) and the inputs under `attachments/` are not documents:
//! the workflow is shown in the Workflow rail and attachments are inputs.
//!
//! Each [`Document`] carries its whole text, its path relative to the issue
//! folder, its kind, the label and one-line description, and its editability:
//! `spec.md`, `tasks.md` and the task files are the person's, editable only
//! while the engine is not driving the run; the engine's record, output,
//! questions, sessions and repairs are always read-only with the sentence
//! that says why. [`Document::edit_permission`] states both rules in one
//! place, and [`engine_owns`] is the one reading of when the folder belongs
//! to the engine. Reading never writes; the write guard stays
//! `screens::write_artifact`.
//!
//! Both readers share [`ReadGeneration`] from `task_read`: a screen starts a
//! token with each background read and adopts the result only while it is
//! still current, so a slow folder read cannot replace a newer one.

use std::path::{Path, PathBuf};

use gpui::{
    AnyElement, App, AppContext as _, Context, Entity, Hsla, IntoElement as _, ParentElement as _,
    SharedString, Styled as _, Window, div, px,
};
use warp_flow_core::artifact::Document as ArtifactDocument;
use warpui_kit_markdown::{LiveEditor, LiveEditorState};

use crate::store;

pub(crate) use super::task_read::ReadGeneration;

/// A read-only markdown document with the engine's reading column and side
/// margins removed. A band that already pads its own surface uses this so the
/// document starts flush with the band's padding instead of sitting inside a
/// second, narrower column.
pub(crate) fn render_flush_document(
    editor: &gpui::Entity<LiveEditorState>,
    text_size: f32,
    cx: &App,
) -> AnyElement {
    let height = editor.read(cx).content_height().max(1.);
    let element = LiveEditor::new(editor)
        .read_only(true)
        .fit_content(true)
        .text_size(px(text_size))
        .unbounded_column()
        .margin_x_em(0.0)
        .top_margin_em(0.0);
    div()
        .w_full()
        .h(px(height))
        .child(element)
        .into_any_element()
}

/// Creates an editable live editor hosting `text`, with `base_dir` for the
/// relative links and images in it and height chasing wired to the owning
/// view: the state notifies on every edit and layout move, and the owner
/// repaints so an outer scrolling column can wrap the editor at its laid-out
/// height. The caller decides when to write `value()` back and owns the
/// clean/dirty comparison.
pub(crate) fn editable_document<C: 'static>(
    text: SharedString,
    base_dir: Option<PathBuf>,
    window: &mut Window,
    cx: &mut Context<C>,
) -> Entity<LiveEditorState> {
    let editor = cx.new(|cx| {
        let mut state = LiveEditorState::new(window, cx);
        state.set_read_only(false, cx);
        state.set_base_dir(base_dir, cx);
        state.set_fit_content(true, cx);
        state.set_value(text, window, cx);
        state
    });
    let owner = cx.entity().downgrade();
    cx.observe(&editor, move |_, _, cx| {
        let owner = owner.clone();
        cx.defer(move |cx| {
            if let Some(owner) = owner.upgrade() {
                owner.update(cx, |_, cx| cx.notify());
            }
        });
    })
    .detach();
    editor
}

/// Renders the live editor at the band's reading measure, sized to its
/// content. Unlike [`render_flush_document`] this does not force read-only:
/// the editor's own state decides between editing and reading, and its
/// `content_height()` chases the text so the enclosing Run column scrolls.
pub(crate) fn render_flush_editor(
    editor: &Entity<LiveEditorState>,
    text_size: f32,
    surface: impl Into<Hsla>,
    aria_label: impl Into<SharedString>,
    cx: &App,
) -> AnyElement {
    let height = editor.read(cx).content_height().max(1.);
    let element = LiveEditor::new(editor)
        .aria_label(aria_label)
        .fit_content(true)
        .text_size(px(text_size))
        .surface(surface)
        .unbounded_column()
        .margin_x_em(0.0)
        .top_margin_em(0.0);
    div()
        .w_full()
        .h(px(height))
        .child(element)
        .into_any_element()
}

/// The kind of real issue-folder document, in the approved list order.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum DocumentKind {
    Spec,
    Tasks,
    Task,
    Produced,
    Run,
    Question,
    Session,
    Repair,
    /// `workflow.toml`, which the default list excludes. Callers that still
    /// append the workflow row explicitly can label it with this kind.
    #[allow(
        dead_code,
        reason = "the shared reader keeps the workflow kind for callers that include the explicit workflow row; Documents excludes it"
    )]
    Workflow,
}

impl DocumentKind {
    /// The approved order of the real issue-folder documents. `Workflow` is
    /// not part of the default document list.
    pub(crate) const APPROVED: [Self; 8] = [
        Self::Spec,
        Self::Tasks,
        Self::Task,
        Self::Produced,
        Self::Run,
        Self::Question,
        Self::Session,
        Self::Repair,
    ];

    /// Where the kind sorts in the approved list; the workflow row sorts after
    /// the real documents when a caller includes one.
    fn rank(self) -> usize {
        Self::APPROVED
            .iter()
            .position(|kind| *kind == self)
            .unwrap_or(Self::APPROVED.len())
    }
}

/// One real file in an issue folder, read whole.
#[derive(Clone, Debug)]
pub(crate) struct Document {
    /// The file's path on disk.
    pub(crate) path: PathBuf,
    /// The file's path relative to the issue folder, `/`-separated.
    pub(crate) relative: String,
    /// Which part of the run the file belongs to.
    pub(crate) kind: DocumentKind,
    /// The strip's role name (`Spec`, `Task 01`, `Review 01`, …).
    pub(crate) label: String,
    /// The row's one-line meaning.
    pub(crate) description: String,
    /// The file's whole text, front matter included.
    pub(crate) text: String,
    /// Whether a person owns the file: `spec.md`, `tasks.md`, task files.
    pub(crate) editable: bool,
    /// Why the file is read-only when it is not the person's.
    pub(crate) lock_note: Option<&'static str>,
}

/// The exact line a person's file shows while the engine drives the run.
pub(crate) const ENGINE_DRIVING_NOTE: &str = "Read-only: Warp Flow is driving this run; its folder is the engine's until it stops at a step boundary.";

impl Document {
    /// Whether a person may edit this file right now: only a person's file and
    /// only while the engine is not driving the run.
    pub(crate) fn edit_permission(&self, engine_owns: bool) -> Result<(), &'static str> {
        if self.editable && !engine_owns {
            Ok(())
        } else {
            Err(self
                .lock_note_for(engine_owns)
                .unwrap_or("Read-only: the engine owns this file."))
        }
    }

    /// The read-only line for this file, given whether the engine owns the
    /// folder: a person's file names the driving engine, the engine's own
    /// file keeps its own reason.
    pub(crate) fn lock_note_for(&self, engine_owns: bool) -> Option<&'static str> {
        if self.editable && engine_owns {
            Some(ENGINE_DRIVING_NOTE)
        } else {
            self.lock_note
        }
    }
}

/// Whether the engine owns the folder right now: this window's host is
/// driving the run, or its record says `running` (a CLI or another process
/// owns it). A paused, blocked or terminal record with no driver is the
/// person's.
pub(crate) fn engine_owns(run: &store::Run, driving: bool) -> bool {
    driving || run.status.is_running()
}

/// The issue folder's real documents in the approved order, plus the first
/// read error in one line.
#[derive(Debug, Default)]
pub(crate) struct FolderRead {
    pub(crate) files: Vec<Document>,
    pub(crate) error: Option<String>,
}

/// Read the issue folder's real markdown documents, in the approved order.
///
/// Pure filesystem work: it runs on the background executor, never in a
/// frame, and never writes. `workflow.toml` and `attachments/` are not read
/// or listed; a missing folder is an empty list, not an error, and an
/// unreadable file or folder is the one error line.
pub(crate) fn read_folder(issue: &Path) -> FolderRead {
    let mut read = FolderRead::default();
    let mut raw: Vec<(PathBuf, String, String)> = Vec::new();
    // The folder is the protocol, so the reader lists what is there: the
    // person's plan, the documents steps wrote (`summary.md`, `review-NN.md`,
    // …), the record, the harness's own files. A hardcoded list is how a
    // review or a session goes missing.
    match std::fs::read_dir(issue) {
        Ok(entries) => {
            for path in documents(entries, is_markdown) {
                read_one(&mut read, issue, &mut raw, path);
            }
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => {
            read.error = Some(format!("{}: {error}", issue.display()));
        }
    }
    for folder in ["issues", "questions", "sessions", "repairs"] {
        let dir = issue.join(folder);
        let entries = match std::fs::read_dir(&dir) {
            Ok(entries) => entries,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
            Err(error) => {
                read.error
                    .get_or_insert_with(|| format!("{}: {error}", dir.display()));
                continue;
            }
        };
        for path in documents(entries, is_markdown) {
            read_one(&mut read, issue, &mut raw, path);
        }
    }
    let task_count = raw
        .iter()
        .filter(|(_, relative, _)| kind_of(relative) == Some(DocumentKind::Task))
        .count();
    let files: Vec<Document> = raw
        .into_iter()
        .filter_map(|(path, relative, text)| document_for(path, relative, text, task_count))
        .collect();
    read.files = order_documents(files);
    read
}

/// Order documents in the approved list order: by kind, then by relative path.
/// A caller that supplies an explicit workflow row sorts it after the real
/// documents.
pub(crate) fn order_documents(files: Vec<Document>) -> Vec<Document> {
    let mut files = files;
    files.sort_by(|a, b| {
        a.kind
            .rank()
            .cmp(&b.kind.rank())
            .then_with(|| a.relative.cmp(&b.relative))
    });
    files
}

/// Whether a file is markdown.
pub(crate) fn is_markdown(path: &Path) -> bool {
    path.extension().and_then(|ext| ext.to_str()) == Some("md")
}

/// Read one file whole. A missing file is `Ok(None)`; any other read failure
/// is the path and reason, one line.
#[allow(
    dead_code,
    reason = "the shared reader keeps single-file reads for callers that do not need the whole folder listing"
)]
pub(crate) fn read_text(path: &Path) -> Result<Option<String>, String> {
    match std::fs::read_to_string(path) {
        Ok(text) => Ok(Some(text)),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(format!("{}: {error}", path.display())),
    }
}

/// One folder's sorted files, keeping those `keep` accepts.
fn documents(entries: std::fs::ReadDir, keep: impl Fn(&Path) -> bool) -> Vec<PathBuf> {
    let mut paths: Vec<PathBuf> = entries
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| path.is_file() && keep(path))
        .collect();
    paths.sort();
    paths
}

/// Read one markdown file into `raw`; a file that cannot be read is the
/// folder's one error line, not a failed folder.
fn read_one(
    read: &mut FolderRead,
    issue: &Path,
    raw: &mut Vec<(PathBuf, String, String)>,
    path: PathBuf,
) {
    let relative = match path.strip_prefix(issue) {
        Ok(relative) => relative.to_string_lossy().replace('\\', "/"),
        Err(_) => return,
    };
    match std::fs::read_to_string(&path) {
        Ok(text) => raw.push((path, relative, text)),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => {
            read.error
                .get_or_insert_with(|| format!("{}: {error}", path.display()));
        }
    }
}

/// Which part of the run a path under the issue folder belongs to, or `None`
/// for a file the reader never lists (the workflow and anything outside the
/// known folders).
fn kind_of(relative: &str) -> Option<DocumentKind> {
    let path = Path::new(relative);
    let name = path.file_name()?.to_str()?;
    let folder = path
        .parent()
        .and_then(|parent| parent.to_str())
        .unwrap_or("");
    match (name, folder) {
        ("spec.md", "") => Some(DocumentKind::Spec),
        ("tasks.md", "") => Some(DocumentKind::Tasks),
        ("run.md", "") => Some(DocumentKind::Run),
        ("workflow.toml", "") => None,
        (_, "issues") => Some(DocumentKind::Task),
        (_, "questions") => Some(DocumentKind::Question),
        (_, "sessions") => Some(DocumentKind::Session),
        (_, "repairs") => Some(DocumentKind::Repair),
        (_, "") => Some(DocumentKind::Produced),
        _ => None,
    }
}

/// A document's display metadata and editability.
struct Meta {
    label: String,
    description: String,
    editable: bool,
    lock_note: Option<&'static str>,
}

/// Build one listed document with the metadata its kind shows.
fn document_for(
    path: PathBuf,
    relative: String,
    text: String,
    task_count: usize,
) -> Option<Document> {
    let kind = kind_of(&relative)?;
    let name = path
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default();
    let meta = match kind {
        DocumentKind::Spec => Meta {
            label: "Spec".to_owned(),
            description: "the ticket, as triaged".to_owned(),
            editable: true,
            lock_note: None,
        },
        DocumentKind::Tasks => Meta {
            label: "Tasks".to_owned(),
            description: match task_count {
                0 => "the task list, in order".to_owned(),
                1 => "1 task, in order".to_owned(),
                other => format!("{other} tasks, in order"),
            },
            editable: true,
            lock_note: None,
        },
        DocumentKind::Task => Meta {
            label: format!("Task {}", name.split('-').next().unwrap_or(&name)),
            description: "the task, as planned".to_owned(),
            editable: true,
            lock_note: None,
        },
        DocumentKind::Produced => produced_meta(&path),
        DocumentKind::Run => Meta {
            label: "Run record".to_owned(),
            description: "the engine's own record".to_owned(),
            editable: false,
            lock_note: Some(
                "Read-only: `run.md` is the engine's record of what happened; this screen never writes it.",
            ),
        },
        DocumentKind::Question => Meta {
            label: format!("Q{}", file_stem(&path)),
            description: "the open question".to_owned(),
            editable: false,
            lock_note: Some(
                "Read-only: a question is answered on the Run tab, which writes the answer the engine reads.",
            ),
        },
        DocumentKind::Session => session_meta(&path, &text),
        DocumentKind::Repair => repair_meta(&path, &text),
        DocumentKind::Workflow => return None,
    };
    Some(Document {
        path,
        relative,
        kind,
        label: meta.label,
        description: meta.description,
        text,
        editable: meta.editable,
        lock_note: meta.lock_note,
    })
}

/// One top-level document a step wrote: `summary.md`, `review-01.md`, or a
/// name this build has not heard of yet.
fn produced_meta(path: &Path) -> Meta {
    let stem = file_stem(path);
    let (label, description) = match stem.strip_prefix("review-") {
        Some(number) if !number.is_empty() && number.chars().all(|c| c.is_ascii_digit()) => (
            format!("Review {number}"),
            format!("task {number}'s review"),
        ),
        _ if stem == "summary" => (
            "Summary".to_owned(),
            "what the run did, in the harness's words".to_owned(),
        ),
        _ => (
            title_word(&stem.replace('-', " ")),
            "a document a step wrote".to_owned(),
        ),
    };
    Meta {
        label,
        description,
        editable: false,
        lock_note: Some("Read-only: a step wrote this file; it is the run's output, not a draft."),
    }
}

/// One harness session's own record, named by the step and task it ran for.
fn session_meta(path: &Path, text: &str) -> Meta {
    let document = ArtifactDocument::parse(text).ok();
    let field = |key: &str| document.as_ref().and_then(|doc| doc.front.get(key));
    let step = field("step")
        .map(str::to_owned)
        .unwrap_or_else(|| title_word(&file_stem(path).replace('-', " ")));
    let task = field("task");
    let label = match task {
        Some(task) => format!("Session {step} · task {task}"),
        None => format!("Session {step}"),
    };
    let description = match (field("attempt"), field("status")) {
        (Some(attempt), Some(status)) => format!("attempt {attempt} · {status}"),
        (_, Some(status)) => status.to_owned(),
        _ => "the harness's account of this step".to_owned(),
    };
    Meta {
        label,
        description,
        editable: false,
        lock_note: Some(
            "Read-only: what the harness said in this step; the engine writes it when the session settles.",
        ),
    }
}

/// One repair record, named by the attempt it belongs to.
fn repair_meta(path: &Path, text: &str) -> Meta {
    let document = ArtifactDocument::parse(text).ok();
    let field = |key: &str| document.as_ref().and_then(|doc| doc.front.get(key));
    let step = field("step").unwrap_or("—");
    let description = match (field("attempt"), field("outcome")) {
        (Some(attempt), Some(outcome)) => format!("{step} attempt {attempt} · {outcome}"),
        (_, Some(outcome)) => format!("{step} · {outcome}"),
        _ => "why this attempt stopped".to_owned(),
    };
    Meta {
        label: format!("Repair {}", file_stem(path)),
        description,
        editable: false,
        lock_note: Some("Read-only: the engine's record of why this attempt stopped."),
    }
}

/// A file's stem, as a string.
fn file_stem(path: &Path) -> String {
    path.file_stem()
        .map(|stem| stem.to_string_lossy().into_owned())
        .unwrap_or_default()
}

/// A word at the start of a sentence: `review 01` stays as it is, `summary`
/// becomes `Summary`.
fn title_word(text: &str) -> String {
    let mut chars = text.chars();
    match chars.next() {
        Some(first) => first.to_uppercase().chain(chars).collect(),
        None => String::new(),
    }
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::{Path, PathBuf};

    use super::*;
    use crate::store;

    /// A throwaway folder removed when the test ends, whatever happens.
    struct Scratch(PathBuf);

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn scratch(name: &str) -> (Scratch, PathBuf) {
        let root = std::env::temp_dir().join(format!(
            "warpflow-document-read-{name}-{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&root);
        fs::create_dir_all(&root).expect("scratch folder");
        (Scratch(root.clone()), root)
    }

    fn write(path: &Path, text: &str) {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).expect("document folder");
        }
        fs::write(path, text).expect("document file");
    }

    /// A scratch issue folder with every kind of real document, plus the
    /// workflow and an attachment that must stay out of the list.
    fn seed_issue(root: &Path) -> PathBuf {
        let issue = root.join(".scratch/demo");
        write(
            &issue.join("spec.md"),
            "---\nstatus: ready-for-agent\n---\n\n# Demo run\n\nThe body a person edits.\n",
        );
        write(&issue.join("tasks.md"), "# Tasks\n\n- [ ] 01 Demo\n");
        write(
            &issue.join("issues/01-demo.md"),
            "---\nstatus: ready-for-agent\n---\n\n# 01: Demo\n\n\
             **What to build:** the first task.\n",
        );
        write(&issue.join("issues/02-later.md"), "# 02: Later\n");
        write(
            &issue.join("other-notes.md"),
            "# Notes\n\nA produced file.\n",
        );
        write(
            &issue.join("review-01.md"),
            "---\nverdict: changes\n---\n\n# Review\n\nThe retry is unguarded.\n",
        );
        write(&issue.join("summary.md"), "# Summary\n\nThe run landed.\n");
        write(
            &issue.join("run.md"),
            "---\nissue: demo\nstatus: paused\n---\n\n# Run\n",
        );
        write(
            &issue.join("questions/01.md"),
            "---\nkind: approve\nstate: open\n---\n\n# Question 01: may I?\n",
        );
        write(
            &issue.join("sessions/analyze.md"),
            "---\nstep: analyze\nattempt: 1\nstatus: done\n---\n\n# Session: analyze\n",
        );
        write(
            &issue.join("repairs/01.md"),
            "---\nstep: analyze\nattempt: 1\noutcome: blocked\n---\n\n# Repair 01\n",
        );
        write(
            &issue.join("workflow.toml"),
            "schema = 3\nname = \"implement\"\nrevision = 1\n",
        );
        write(
            &issue.join("attachments/input.md"),
            "# Input\n\nAn attachment.\n",
        );
        write(&issue.join("elsewhere/ignored.md"), "# Elsewhere\n");
        issue
    }

    fn relative(files: &[Document]) -> Vec<&str> {
        files.iter().map(|file| file.relative.as_str()).collect()
    }

    #[test]
    fn lists_the_real_markdown_documents_in_the_approved_order() {
        let (_scratch, root) = scratch("order");
        let issue = seed_issue(&root);

        let read = read_folder(&issue);
        assert!(read.error.is_none(), "{:?}", read.error);
        assert_eq!(
            relative(&read.files),
            vec![
                "spec.md",
                "tasks.md",
                "issues/01-demo.md",
                "issues/02-later.md",
                "other-notes.md",
                "review-01.md",
                "summary.md",
                "run.md",
                "questions/01.md",
                "sessions/analyze.md",
                "repairs/01.md",
            ],
            "the approved order is spec, tasks, task files, produced files, run.md, \
             questions, sessions, repairs"
        );
        let mut kinds: Vec<DocumentKind> = read.files.iter().map(|file| file.kind).collect();
        kinds.dedup();
        assert_eq!(
            kinds,
            DocumentKind::APPROVED.to_vec(),
            "every kind appears, in the approved order"
        );
        assert_eq!(
            read.files
                .iter()
                .map(|file| file.label.as_str())
                .collect::<Vec<_>>(),
            vec![
                "Spec",
                "Tasks",
                "Task 01",
                "Task 02",
                "Other notes",
                "Review 01",
                "Summary",
                "Run record",
                "Q01",
                "Session analyze",
                "Repair 01",
            ]
        );
        assert!(
            !read
                .files
                .iter()
                .any(|file| file.relative == "workflow.toml"
                    || file.relative.starts_with("attachments/")
                    || file.relative.starts_with("elsewhere/")),
            "the workflow and attachments are not in the default document list"
        );
        assert!(
            !read
                .files
                .iter()
                .any(|file| file.kind == DocumentKind::Workflow),
            "no workflow kind comes from the reader"
        );

        let spec = read
            .files
            .iter()
            .find(|file| file.relative == "spec.md")
            .expect("spec.md is listed");
        assert!(
            spec.text.starts_with("---") && spec.text.contains("The body a person edits."),
            "the whole text is readable, front matter included: {:?}",
            spec.text
        );
        assert_eq!(spec.path, issue.join("spec.md"));
        let tasks = read
            .files
            .iter()
            .find(|file| file.relative == "tasks.md")
            .expect("tasks.md is listed");
        assert_eq!(tasks.description, "2 tasks, in order");
        let question = read
            .files
            .iter()
            .find(|file| file.kind == DocumentKind::Question)
            .expect("the question is listed");
        assert!(
            question.text.contains("# Question 01: may I?"),
            "{:?}",
            question.text
        );
    }

    #[test]
    fn absent_files_are_not_invented() {
        let (_scratch, root) = scratch("absent");
        let issue = root.join(".scratch/minimal");
        write(&issue.join("spec.md"), "# Only the spec\n");

        let read = read_folder(&issue);
        assert!(read.error.is_none(), "{:?}", read.error);
        assert_eq!(relative(&read.files), vec!["spec.md"]);
        let spec = &read.files[0];
        assert_eq!(spec.kind, DocumentKind::Spec);
        assert!(spec.editable);
        assert!(spec.lock_note.is_none());
        assert!(spec.edit_permission(false).is_ok());
    }

    #[test]
    fn person_files_are_editable_only_while_the_engine_is_idle() {
        let (_scratch, root) = scratch("editability");
        let issue = seed_issue(&root);
        let read = read_folder(&issue);

        for relative in [
            "spec.md",
            "tasks.md",
            "issues/01-demo.md",
            "issues/02-later.md",
        ] {
            let doc = read
                .files
                .iter()
                .find(|file| file.relative == relative)
                .unwrap_or_else(|| panic!("{relative} is listed"));
            assert!(doc.editable, "{relative} is a person's file");
            assert_eq!(doc.lock_note, None, "{relative} has no lock of its own");
            assert_eq!(
                doc.edit_permission(false),
                Ok(()),
                "{relative} edits while idle"
            );
            assert_eq!(doc.lock_note_for(false), None);
            assert_eq!(
                doc.edit_permission(true),
                Err(ENGINE_DRIVING_NOTE),
                "{relative} refuses while the engine drives"
            );
            assert_eq!(doc.lock_note_for(true), Some(ENGINE_DRIVING_NOTE));
        }

        for relative in [
            "run.md",
            "review-01.md",
            "summary.md",
            "other-notes.md",
            "questions/01.md",
            "sessions/analyze.md",
            "repairs/01.md",
        ] {
            let doc = read
                .files
                .iter()
                .find(|file| file.relative == relative)
                .unwrap_or_else(|| panic!("{relative} is listed"));
            assert!(!doc.editable, "{relative} belongs to the engine");
            let note = doc
                .lock_note
                .unwrap_or_else(|| panic!("{relative} says why it is read-only"));
            assert_eq!(doc.edit_permission(false), Err(note));
            assert_eq!(doc.edit_permission(true), Err(note));
            assert_eq!(doc.lock_note_for(true), Some(note));
        }
    }

    #[test]
    fn a_running_record_is_the_engines_even_without_a_driver() {
        let (_scratch, root) = scratch("ownership");
        let issue = seed_issue(&root);
        let scan = || {
            store::scan(std::slice::from_ref(&root))
                .runs()
                .next()
                .cloned()
                .expect("the scan sees the seeded run")
        };
        let paused = scan();
        assert_eq!(paused.status, store::RunState::Paused);
        assert!(!engine_owns(&paused, false), "a paused record is editable");
        assert!(engine_owns(&paused, true), "a driving host owns the folder");

        write(
            &issue.join("run.md"),
            "---\nissue: demo\nstatus: running\n---\n\n# Run\n",
        );
        let running = scan();
        assert_eq!(running.status, store::RunState::Running);
        assert!(
            engine_owns(&running, false),
            "a running record is the engine's without this window driving it"
        );

        let read = read_folder(&issue);
        let spec = read
            .files
            .iter()
            .find(|file| file.relative == "spec.md")
            .expect("spec.md is listed");
        assert_eq!(
            spec.edit_permission(engine_owns(&running, false)),
            Err(ENGINE_DRIVING_NOTE)
        );
    }

    #[test]
    fn a_missing_folder_is_empty_and_a_read_failure_is_one_line() {
        let (_scratch, root) = scratch("missing");
        let missing = read_folder(&root.join("nope"));
        assert!(missing.files.is_empty());
        assert!(missing.error.is_none(), "a missing folder is not an error");

        let not_a_dir = root.join("not-a-dir");
        fs::write(&not_a_dir, "a file where the folder should be").expect("the obstacle");
        let failed = read_folder(&not_a_dir);
        assert!(failed.files.is_empty());
        let error = failed.error.expect("the read error is reported");
        assert!(error.contains("not-a-dir"), "{error}");
    }

    #[test]
    fn read_text_reads_a_file_and_treats_missing_as_none() {
        let (_scratch, root) = scratch("text");
        let path = root.join("workflow.toml");
        fs::write(&path, "revision = 1\n").expect("the file");
        assert_eq!(
            read_text(&path).expect("the file reads").as_deref(),
            Some("revision = 1\n")
        );
        assert_eq!(
            read_text(&root.join("missing.toml")).expect("missing is not an error"),
            None
        );
    }

    #[test]
    fn a_stale_folder_read_is_dropped_once_a_newer_one_starts() {
        let mut generation = ReadGeneration::default();
        let first = generation.begin();
        assert!(generation.is_current(first));

        let second = generation.begin();
        assert_ne!(first, second, "every read gets a new token");
        assert!(
            !generation.is_current(first),
            "a slow answer for an older folder read is stale"
        );
        assert!(generation.is_current(second), "the newest read is current");
    }
}
