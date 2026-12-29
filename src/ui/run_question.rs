//! The open-question context, its sticky answer bar and the Open brief dialog.
//!
//! When a run has an open question, the Run tab splits the decision into a
//! scrollable [`FlowApp::render_question_context`] (human title, scope,
//! explanation and the full `spec.md` / `summary.md` or question brief rendered
//! once inline) above a pinned [`FlowApp::render_question_answer_bar`] (the real
//! radio choices or option rows, an optional note or text area, the primary
//! Answer, helper and the footer truth with Abandon).
//!
//! Engine approval questions (`kind: approve`) are radio-choice cards with real
//! labels and consequences, and the primary button writes the literal `yes` or
//! `no` the engine reads (plus an optional `: note`). On the plan gate
//! a prompt alone is the answer `no`: it sends the plan back to analyze; the
//! other approvals require a chosen side. The two shipped human gates get
//! their approved copy; other approvals derive their consequence text from the
//! pinned graph. A typed question (`select`, `multi`, `text`, ADR-0034) renders
//! its one control — a single-choice option list, a checkbox group or a
//! multi-line text area — and writes the answer the engine validates for that
//! shape only when the Answer button is pressed. A harness step's own free-text
//! question keeps the generic field.
//!
//! The Open brief dialog is the read-only evidence behind the two shipped
//! gates: real planning documents for `approve-plan`, `summary.md` and the
//! real changed files for `approve-result`, read live through the shared
//! [`document`] and [`task_read`] readers. It carries no answer form, closes
//! through one history step by ×, Esc, scrim, Close or Back, and its footer
//! opens the same document in Documents.

use std::path::PathBuf;
use std::rc::Rc;

use gpui::prelude::*;
use gpui::{
    AnyElement, Context, FontWeight, KeyDownEvent, MouseButton, Role, SharedString, Window, div,
    px, relative,
};
use gpui_kit::TestSupportExt as _;
use warp_flow_core::graph::{MAX_TEXT_ANSWER_CHARS, Trigger};
use warpui_kit_core::{A11y as _, icon, shell};

use crate::host::Phase;
use crate::store::{self, Question, Run, RunKey};
use crate::theme;
use crate::ui::document::{self, DocumentKind, FolderRead};
use crate::ui::task_read::{self, TaskRead};
use crate::ui::window::{DocSlot, FlowApp, ensure_document, tag};

use super::{count_word, ghost_button, primary_button, probed};

/// Which shipped evidence the Open brief dialog shows.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum BriefScope {
    /// The real planning documents behind the plan approval.
    Plan,
    /// `summary.md` and the task branches' changed files behind the result.
    Result,
}

impl BriefScope {
    fn title(self) -> &'static str {
        match self {
            Self::Plan => "Plan brief",
            Self::Result => "Result brief",
        }
    }
}

/// The two background reads an Open brief performs: the issue folder's real
/// documents, and (for a result gate) each task's branch diff.
struct BriefFetch {
    folder: FolderRead,
    tasks: Vec<(u32, Result<TaskRead, String>)>,
}

/// One real markdown document in the brief, with its read-only editor slot.
struct BriefFile {
    relative: String,
    text: String,
    slot: Option<DocSlot>,
}

/// One real changed file on a task branch, as the result brief shows it.
struct BriefChange {
    path: String,
    task: u32,
    status: &'static str,
    added: usize,
    removed: usize,
    binary: bool,
    branch: String,
    base: String,
}

impl BriefChange {
    fn stats(&self) -> String {
        if self.binary {
            format!("{} · binary", self.status)
        } else {
            format!("{} · +{} −{}", self.status, self.added, self.removed)
        }
    }

    fn provenance(&self) -> String {
        format!("task {:02} · {} → {}", self.task, self.branch, self.base)
    }

    fn description(&self) -> String {
        format!(
            "task {:02} · {} → {} · {}",
            self.task,
            self.branch,
            self.base,
            self.stats()
        )
    }
}

/// The Open brief overlay's state: the question it belongs to, the scope, the
/// live read's result, and the stale-read token that keeps a late answer from
/// replacing a newer brief.
pub(crate) struct BriefState {
    run_key: RunKey,
    pub(super) question_path: PathBuf,
    asked_by: String,
    scope: BriefScope,
    workflow: String,
    issue: PathBuf,
    loading: bool,
    error: Option<String>,
    files: Vec<BriefFile>,
    changes: Vec<BriefChange>,
    notes: Vec<String>,
    open_target: Option<PathBuf>,
}

impl BriefState {
    fn new(run: &Run, question: &Question, scope: BriefScope) -> Self {
        Self {
            run_key: run.key.clone(),
            question_path: question.path.clone(),
            asked_by: question.asked_by.clone(),
            scope,
            workflow: run.workflow.clone(),
            issue: run.dir.clone(),
            loading: true,
            error: None,
            files: Vec::new(),
            changes: Vec::new(),
            notes: Vec::new(),
            open_target: None,
        }
    }

    /// Adopt one folder read: real planning documents for a plan gate, or
    /// `summary.md` and the task branches' changed files for a result gate.
    /// Missing evidence is a sentence, never a fabricated panel.
    fn adopt(&mut self, fetch: BriefFetch) {
        self.loading = false;
        let BriefFetch { folder, tasks } = fetch;
        self.error = folder.error;
        let mut files = folder.files;
        self.changes.clear();
        self.notes.clear();
        match self.scope {
            BriefScope::Plan => {
                files.retain(|doc| {
                    matches!(
                        doc.kind,
                        DocumentKind::Spec | DocumentKind::Tasks | DocumentKind::Task
                    ) || (doc.kind == DocumentKind::Produced && plan_named(&doc.relative))
                });
                if files.is_empty() {
                    self.notes
                        .push("No planning artifacts are in this issue folder yet.".to_owned());
                }
                self.open_target = files
                    .iter()
                    .find(|doc| doc.kind == DocumentKind::Spec)
                    .or_else(|| files.first())
                    .map(|doc| doc.path.clone());
            }
            BriefScope::Result => {
                let summary = files
                    .iter()
                    .position(|doc| doc.relative == "summary.md")
                    .map(|index| files.remove(index));
                match summary {
                    Some(doc) => {
                        self.open_target = Some(doc.path.clone());
                        files = vec![doc];
                    }
                    None => {
                        files.clear();
                        self.notes
                            .push("summary.md is not in this issue folder yet.".to_owned());
                    }
                }
                for (number, read) in tasks {
                    match read {
                        Ok(read) => {
                            if !read.diff.exists {
                                self.notes.push(format!(
                                    "task {number:02}: branch {} does not exist yet.",
                                    read.diff.branch
                                ));
                                continue;
                            }
                            for change in read.diff.files {
                                self.changes.push(BriefChange {
                                    path: change.path,
                                    task: number,
                                    status: change.status.word(),
                                    added: change.added,
                                    removed: change.removed,
                                    binary: change.binary,
                                    branch: read.diff.branch.clone(),
                                    base: read.diff.base.clone(),
                                });
                            }
                        }
                        Err(error) => self.notes.push(format!("task {number:02}: {error}")),
                    }
                }
                if self.changes.is_empty() && self.notes.is_empty() {
                    self.notes
                        .push("No changed files are recorded for this run's tasks.".to_owned());
                }
            }
        }
        self.files = files
            .into_iter()
            .map(|doc| BriefFile {
                relative: doc.relative,
                text: doc.text,
                slot: None,
            })
            .collect();
    }
}

fn plan_named(relative: &str) -> bool {
    relative
        .rsplit('/')
        .next()
        .is_some_and(|name| name.to_ascii_lowercase().contains("plan"))
}

/// Which shipped gate this approval is, by the step that asked it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum GateKind {
    Plan,
    Result,
    Other,
}

fn gate_kind(question: &Question) -> GateKind {
    match question.asked_by.as_str() {
        "approve-plan" => GateKind::Plan,
        "approve-result" => GateKind::Result,
        _ => GateKind::Other,
    }
}

/// The pinned workflow revision a run names: the graph's revision when it was
/// read, else the `workflow@revision` record the scan carries.
fn run_revision(run: &Run) -> Option<String> {
    run.graph
        .as_ref()
        .map(|graph| graph.revision.to_string())
        .or_else(|| {
            run.workflow
                .rsplit_once('@')
                .map(|(_, revision)| revision.trim().to_owned())
        })
        .filter(|revision| !revision.is_empty() && revision != "—")
}

/// The brief a question has, if the question is one of the two shipped gates.
fn brief_scope(question: &Question) -> Option<BriefScope> {
    if question.kind != "approve" {
        return None;
    }
    match gate_kind(question) {
        GateKind::Plan => Some(BriefScope::Plan),
        GateKind::Result => Some(BriefScope::Result),
        GateKind::Other => None,
    }
}

/// The copy and outcome labels for an engine approval question.
struct ApproveCopy {
    /// The short, human explanation the card shows in place of the engine's
    /// boilerplate question body. Empty means the raw question body is kept.
    body: &'static str,
    yes_label: &'static str,
    yes_consequence: String,
    yes_cta: &'static str,
    no_label: &'static str,
    no_consequence: String,
    no_cta: &'static str,
    helper: &'static str,
}

fn approve_copy(run: &Run, question: &Question) -> ApproveCopy {
    match gate_kind(question) {
        GateKind::Plan => ApproveCopy {
            body: "The plan is ready. Approve to start coding, or send it back with a prompt.",
            yes_label: "Approve the plan",
            yes_consequence: "Starts coding the tasks in the plan.".to_owned(),
            yes_cta: "Approve and start coding",
            no_label: "Send it back to analyze",
            no_consequence: "Sends the plan back to analyze with your prompt.".to_owned(),
            no_cta: "Send prompt to analyze",
            // A plan prompt is the literal answer `no`: say so where the
            // person types, so typing a note cannot silently reject the plan.
            helper: "What should analyze change? Sending this rejects the plan.",
        },
        GateKind::Result => ApproveCopy {
            body: "The result is ready. Approve to finish the run and clean up, or hold to keep the worktrees for review.",
            yes_label: "Approve the result",
            yes_consequence: "Finishes the run and removes the worktrees.".to_owned(),
            yes_cta: "Approve result",
            no_label: "Hold the result",
            no_consequence: "Stops here and keeps the worktrees.".to_owned(),
            no_cta: "Hold the run",
            helper: "",
        },
        GateKind::Other => {
            let (yes, no) = graph_consequences(run, question);
            ApproveCopy {
                body: "",
                yes_label: "Approve",
                yes_consequence: yes,
                yes_cta: "Send approval",
                no_label: "Reject",
                no_consequence: no,
                no_cta: "Send rejection",
                helper: "The engine reads the first word as yes or no; any other word stops the run.",
            }
        }
    }
}

/// What each side of a custom approval does, from the pinned graph: the
/// triggered edges when they exist, else the dependents that advance after yes
/// and the block that an edgeless no leaves.
fn graph_consequences(run: &Run, question: &Question) -> (String, String) {
    let no_block = "Stops the run for a person to look at.".to_owned();
    let Some(graph) = run.graph.as_ref() else {
        return ("Continues the run.".to_owned(), no_block);
    };
    let Some(step) = graph.step(&question.asked_by) else {
        return (
            format!("Continues the run after {}.", question.asked_by),
            no_block,
        );
    };
    let yes_edges: Vec<&str> = step
        .edges
        .iter()
        .filter(|edge| edge.when == Trigger::AnswerYes)
        .map(|edge| edge.to.as_str())
        .collect();
    let no_edges: Vec<&str> = step
        .edges
        .iter()
        .filter(|edge| edge.when == Trigger::AnswerNo)
        .map(|edge| edge.to.as_str())
        .collect();
    let yes = if yes_edges.is_empty() {
        let dependents: Vec<&str> = graph
            .steps
            .iter()
            .filter(|other| {
                other.id != step.id
                    && graph
                        .dependencies(other)
                        .iter()
                        .any(|dependency| dependency == &step.id)
            })
            .map(|other| other.id.as_str())
            .collect();
        if !dependents.is_empty() {
            format!("Continues to {}.", dependents.join(" or "))
        } else if let Some(next) = graph
            .steps
            .iter()
            .skip_while(|other| other.id != step.id)
            .skip(1)
            .find(|other| other.enabled)
        {
            format!("Continues to {}.", next.id)
        } else {
            "Completes the run.".to_owned()
        }
    } else {
        format!("Continues to {}.", yes_edges.join(" or "))
    };
    let no = if no_edges.is_empty() {
        no_block
    } else {
        format!("Sends the run back to {}.", no_edges.join(" or "))
    };
    (yes, no)
}

/// The helper line under the answer controls. The plan gate's prompt is the
/// literal answer `no` until the person picks `yes`, so the helper stays
/// visible before and while a rejection prompt is typed and while `no` is
/// picked; once `yes` is picked a note is a note again and the helper goes
/// quiet.
fn approve_helper(
    copy: Option<&ApproveCopy>,
    question: &Question,
    selected: Option<&str>,
    _plan_prompt: bool,
) -> String {
    let Some(copy) = copy else {
        return generic_helper(&question.kind).to_owned();
    };
    if gate_kind(question) == GateKind::Plan && selected == Some("yes") {
        return String::new();
    }
    copy.helper.to_owned()
}

/// The reason a `text` answer cannot be sent because it exceeds the engine's
/// `MAX_TEXT_ANSWER_CHARS` limit; `None` when it fits.
fn text_answer_limit_reason(typed: &str) -> Option<&'static str> {
    const REASON: &str =
        "Answers are limited to 4,000 characters; shorten the answer before sending";
    (typed.chars().count() > MAX_TEXT_ANSWER_CHARS).then_some(REASON)
}

fn generic_helper(kind: &str) -> &'static str {
    match kind {
        "select" => "The chosen option is written as the answer.",
        "multi" => "Tick the options that apply, then press Answer.",
        _ => "Your text is written as the answer.",
    }
}

fn approve_side<'a>(question: &Question, picked: &'a [String]) -> Option<&'a str> {
    if question.kind != "approve" {
        return None;
    }
    picked
        .iter()
        .map(String::as_str)
        .find(|choice| matches!(*choice, "yes" | "no"))
}

/// The full document an open question reads above its answer bar: `spec.md`
/// for the plan gate and `summary.md` for the result gate (falling back to the
/// question's own body when the artifact is not on disk), and the question
/// body for every other question. Rendered once inline; the answer bar does
/// not repeat it.
pub(super) fn question_doc_source(run: &Run, question: &Question) -> String {
    if question.kind == "approve" {
        match gate_kind(question) {
            GateKind::Plan if !run.spec.trim().is_empty() => return run.spec.clone(),
            GateKind::Result => {
                if let Some(summary) = run
                    .result_summary
                    .clone()
                    .filter(|summary| !summary.trim().is_empty())
                {
                    return summary;
                }
            }
            _ => {}
        }
    }
    question_markdown(&question.body)
}

/// The human-readable heading above an open question's brief. Shipped gates
/// name the decision in words; other questions drop a boilerplate
/// `Question NN: ` prefix when one is present.
fn human_question_title(question: &Question) -> String {
    if question.kind == "approve" {
        match gate_kind(question) {
            GateKind::Plan => return "Plan approval".to_owned(),
            GateKind::Result => return "Result approval".to_owned(),
            GateKind::Other => {}
        }
    }
    let clean = strip_question_number_prefix(&question.title);
    if clean.is_empty() {
        question.title.clone()
    } else {
        clean.to_owned()
    }
}

/// Strip a leading `Question NN: ` prefix without slicing through UTF-8.
fn strip_question_number_prefix(title: &str) -> &str {
    let trimmed = title.trim_start();
    if !trimmed
        .get(..8)
        .is_some_and(|prefix| prefix.eq_ignore_ascii_case("question"))
    {
        return title;
    }
    let after_word = trimmed[8..].trim_start();
    let digits = after_word
        .bytes()
        .take_while(|byte| byte.is_ascii_digit())
        .count();
    if digits == 0 {
        return title;
    }
    let Some(after_colon) = after_word[digits..].trim_start().strip_prefix(':') else {
        return title;
    };
    let clean = after_colon.trim_start();
    if clean.is_empty() { title } else { clean }
}

impl FlowApp {
    // ---- the open question: context above, sticky answer bar below ---------

    /// The scrollable context of an open question: scope and revision meta, a
    /// human decision title, a short explanation when it adds information and
    /// the full `spec.md` / `summary.md` (or question brief) once inline. The
    /// caller places this inside a `flex_1().min_h_0()` scroll container.
    pub(super) fn render_question_context(
        &self,
        run: &Run,
        question: &Question,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let is_approve = question.kind == "approve";
        let copy = is_approve.then(|| approve_copy(run, question));
        let total = run.open_questions.len();
        let task_meta = question
            .task
            .as_deref()
            .filter(|task| !task.trim().is_empty())
            .map(|task| format!(" · task {task}"))
            .unwrap_or_default();

        let mut kicker_left = div()
            .flex()
            .items_center()
            .flex_wrap()
            .gap(px(8.))
            .flex_1()
            .min_w_0()
            .font_family(theme::code_font())
            .text_size(px(theme::font_micro()))
            .font_weight(FontWeight::MEDIUM)
            .child(
                div()
                    .id("flow-question-heading")
                    .debug_selector(|| "flow-question-heading".into())
                    .role(Role::Status)
                    .aria_label("Waiting on you")
                    .test_support()
                    .text_color(theme::CHANGES)
                    .child("Waiting on you"),
            )
            .child(div().text_color(theme::text_muted()).child("·"))
            .child(
                div()
                    .text_color(theme::text_muted())
                    .child(format!("{}{}", question.asked_by, task_meta)),
            );
        if total > 1 {
            // Several open questions arrive when a per-task question asks one
            // per task: answering only answers this (first) open question.
            let position = run
                .open_questions
                .iter()
                .position(|open| open.path == question.path)
                .map_or(1, |index| index + 1);
            kicker_left = kicker_left.child(
                div()
                    .debug_selector(|| "flow-question-count".into())
                    .child(tag(format!("{position} of {total}"))),
            );
        }

        let kicker = div()
            .flex()
            .items_center()
            .gap(px(10.))
            .w_full()
            .px(px(theme::scaled(20.)))
            .pt(px(theme::scaled(14.)))
            .child(kicker_left);

        let heading_text = human_question_title(question);
        let mut heading_block = div()
            .flex()
            .flex_col()
            .w_full()
            .px(px(theme::scaled(20.)))
            .pt(px(theme::scaled(6.)))
            .child(
                div()
                    .id("flow-question-title")
                    .debug_selector(|| "flow-question-title".into())
                    .role(Role::Heading)
                    .aria_label(question.title.clone())
                    .tab_index(0)
                    .focus_visible(|style| style.bg(theme::raised()))
                    .test_support()
                    .text_size(px(theme::font_heading()))
                    .font_weight(FontWeight::SEMIBOLD)
                    .line_height(relative(1.3))
                    .text_color(theme::text())
                    .child(heading_text.clone())
                    .when_some(self.run_ui.question_title.as_ref(), |el, handle| {
                        el.track_focus(handle)
                    }),
            );
        if heading_text != question.title && !question.title.trim().is_empty() {
            heading_block = heading_block.child(
                div()
                    .id("flow-question-original-title")
                    .debug_selector(|| "flow-question-original-title".into())
                    .mt(px(theme::scaled(3.)))
                    .font_family(theme::code_font())
                    .text_size(px(theme::font_micro()))
                    .text_color(theme::text_muted())
                    .child(question.title.clone()),
            );
        }

        let (evidence_word, evidence_file) = match (is_approve, gate_kind(question)) {
            (true, GateKind::Plan) => ("Plan", Some("spec.md")),
            (true, GateKind::Result) => ("Result", Some("summary.md")),
            _ => ("Decision", None),
        };
        let mut evidence_stats = count_word(run.tasks_total, "task");
        if let Some(revision) = run_revision(run) {
            evidence_stats.push_str(&format!(" · revision {revision}"));
        }
        heading_block = heading_block.child(
            div()
                .id("flow-question-evidence")
                .debug_selector(|| "flow-question-evidence".into())
                .role(Role::Status)
                .aria_label(format!("{evidence_word} · {evidence_stats}"))
                .test_support()
                .mt(px(theme::scaled(6.)))
                .text_size(px(theme::font_meta()))
                .text_color(theme::text_muted())
                .child(format!("{evidence_word} · {evidence_stats}")),
        );

        let mut context = div()
            .flex()
            .flex_col()
            .w_full()
            .debug_selector(|| "flow-run-question".into())
            .bg(theme::window_chrome())
            .child(kicker)
            .child(heading_block);

        if let Some(text) = copy
            .as_ref()
            .map(|copy| copy.body)
            .filter(|body| !body.is_empty())
        {
            context = context.child(
                div().px(px(theme::scaled(20.))).child(
                    div()
                        .id("flow-question-explanation-text")
                        .debug_selector(|| "flow-question-explanation".into())
                        .role(Role::Status)
                        .aria_label(text)
                        .test_support()
                        .mt(px(theme::scaled(6.)))
                        .max_w(px(theme::scaled(710.)))
                        .text_size(px(theme::font_sub()))
                        .line_height(relative(1.6))
                        .text_color(theme::text_dim())
                        .child(text),
                ),
            );
        }

        let mut brief = div()
            .id("flow-question-brief-doc")
            .debug_selector(|| "flow-question-brief-doc".into())
            .flex()
            .flex_col()
            .w_full()
            .mt(px(theme::scaled(12.)))
            .pt(px(theme::scaled(10.)))
            .pb(px(theme::scaled(12.)))
            .px(px(theme::scaled(20.)))
            .border_t_1()
            .border_color(theme::hairline());
        let brief_title = evidence_file.map(|label| match label {
            "spec.md" => "Specification · spec.md".to_owned(),
            _ => format!("Summary · {label}"),
        });
        if brief_title.is_some() || brief_scope(question).is_some() {
            let mut brief_head = div()
                .flex()
                .items_center()
                .gap(px(10.))
                .w_full()
                .pb(px(theme::scaled(6.)));
            if let Some(title_text) = brief_title {
                brief_head = brief_head.child(
                    div()
                        .id("flow-question-brief-label")
                        .debug_selector(|| "flow-question-brief-label".into())
                        .role(Role::Status)
                        .aria_label(title_text.clone())
                        .test_support()
                        .flex_1()
                        .min_w_0()
                        .font_family(theme::code_font())
                        .text_size(px(theme::font_micro()))
                        .text_color(theme::text_muted())
                        .child(title_text),
                );
            } else {
                brief_head = brief_head.child(div().flex_1());
            }
            if brief_scope(question).is_some() {
                let brief_question = question.clone();
                brief_head = brief_head.child(
                    div()
                        .id("flow-question-brief-button")
                        .debug_selector(|| "flow-question-brief".into())
                        .role(Role::Button)
                        .aria_label("Open brief")
                        .test_support()
                        .flex_shrink_0()
                        .cursor_pointer()
                        .tab_index(0)
                        .focus_visible(|style| {
                            style.border_color(theme::accent()).bg(theme::accent_soft())
                        })
                        .flex()
                        .items_center()
                        .gap(px(4.))
                        .h(px(theme::scaled(26.)))
                        .px(px(7.))
                        .rounded(px(6.))
                        .text_size(px(theme::font_meta()))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(theme::accent_ink())
                        .hover(|style| style.bg(theme::raised()))
                        .on_click(cx.listener(move |this, _, window, cx| {
                            cx.stop_propagation();
                            this.open_brief(brief_question.clone(), window, cx);
                        }))
                        .child(icon(
                            "icons/icon-file.svg",
                            px(theme::icon_tiny()),
                            theme::accent_ink(),
                        ))
                        .child("Open brief"),
                );
            }
            brief = brief.child(brief_head);
        }
        // When the shipped gate's brief file is absent, the editor slot holds
        // the question's own body — say so plainly instead of presenting that
        // fallback as if it were the missing file.
        let brief_missing = match (is_approve, gate_kind(question)) {
            (true, GateKind::Plan) if run.spec.trim().is_empty() => {
                Some("spec.md is not in this issue folder yet.")
            }
            (true, GateKind::Result)
                if run
                    .result_summary
                    .as_deref()
                    .is_none_or(|s| s.trim().is_empty()) =>
            {
                Some("summary.md is not in this issue folder yet.")
            }
            _ => None,
        };
        if let Some(missing) = brief_missing {
            brief = brief.child(
                div()
                    .id("flow-question-brief-missing")
                    .debug_selector(|| "flow-question-brief-missing".into())
                    .role(Role::Status)
                    .aria_label(missing.to_owned())
                    .test_support()
                    .pb(px(theme::scaled(6.)))
                    .text_size(px(theme::font_sub()))
                    .text_color(theme::text_muted())
                    .child(format!("{missing} Showing the question text instead.")),
            );
        }
        brief = brief.child(match self.run_ui.question.as_ref() {
            Some(slot) => {
                crate::ui::document::render_flush_document(slot.editor(), theme::font_body(), cx)
            }
            None => div()
                .w_full()
                .whitespace_normal()
                .text_size(px(theme::font_body()))
                .line_height(relative(1.55))
                .text_color(theme::text())
                .child(question_doc_source(run, question))
                .into_any_element(),
        });
        context.child(brief).into_any_element()
    }

    /// The sticky bottom answer bar pinned under the open question's context:
    /// the real choices, prompt/note/text input, primary CTA, helper, reason,
    /// error and pending lines, the footer truth and quiet Abandon. The brief
    /// document lives only in [`Self::render_question_context`].
    pub(super) fn render_question_answer_bar(
        &self,
        run: &Run,
        question: &Question,
        phase: Option<Phase>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let is_approve = question.kind == "approve";
        let is_select = question.kind == "select";
        let is_multi = question.kind == "multi";
        let is_text = question.kind == "text";
        let empty_select = is_select && question.options.is_empty();
        let selected = approve_side(question, &self.run_ui.multi);
        let pending = self.run_ui.answer_pending.as_ref() == Some(&question.path);
        let typed = self.answer_field.read(cx).value().to_string();
        let typed_area = self.answer_area.read(cx).value().to_string();
        let picked = picked_option(question, &self.run_ui.multi);
        let ticked = question
            .options
            .iter()
            .any(|option| self.run_ui.multi.contains(option));
        let copy = is_approve.then(|| approve_copy(run, question));
        // A plan prompt is itself the answer `no`: typing what should change
        // and pressing the prompt action sends the plan back to analyze
        // without making the person pick the radio first.
        let plan_prompt = is_approve
            && gate_kind(question) == GateKind::Plan
            && selected.is_none()
            && !typed.trim().is_empty();
        let answer_enabled = if is_approve {
            (selected.is_some() || plan_prompt) && !pending
        } else if is_select {
            !pending && picked.is_some()
        } else if is_multi {
            !pending && ticked
        } else if is_text {
            !pending
                && !typed_area.trim().is_empty()
                && text_answer_limit_reason(&typed_area).is_none()
        } else {
            !pending && (picked.is_some() || ticked || !typed.trim().is_empty())
        };
        // A disabled Answer explains itself in the bar, so a person, keyboard
        // user or screen reader knows what is missing. Approve keeps its
        // existing helper copy.
        const EMPTY_SELECT_REASON: &str =
            "This question declares select with no options, so Flow cannot write an answer.";
        let disabled_reason: Option<&'static str> = if is_approve || answer_enabled || pending {
            None
        } else if is_select {
            Some(if empty_select {
                EMPTY_SELECT_REASON
            } else {
                "Choose an option before answering."
            })
        } else if is_multi {
            Some("Choose at least one option before answering.")
        } else if is_text {
            text_answer_limit_reason(&typed_area).or(Some("Write an answer before answering."))
        } else {
            Some("Write an answer before answering.")
        };

        let mut bar = div()
            .id("flow-question-answer-bar")
            .debug_selector(|| "flow-question-answer-bar".into())
            .flex()
            .flex_col()
            .w_full()
            .flex_shrink_0()
            .bg(theme::window_chrome())
            .border_t_1()
            .border_color(theme::border_light())
            .px(px(theme::scaled(20.)))
            .pt(px(theme::scaled(10.)));

        // Choices sit side by side when the question has two or three, as the
        // design's answer grid does; one or many keep the vertical stack.
        let mut option_elements: Vec<AnyElement> = Vec::new();
        if is_approve {
            if let Some(copy) = copy.as_ref() {
                // The safe side stays on the left; the approval CTA side is the
                // right-hand card.
                for (side, label, consequence, selector) in [
                    (
                        "no",
                        copy.no_label,
                        copy.no_consequence.as_str(),
                        "flow-answer-no",
                    ),
                    (
                        "yes",
                        copy.yes_label,
                        copy.yes_consequence.as_str(),
                        "flow-answer-yes",
                    ),
                ] {
                    let picked_here = selected == Some(side);
                    let side = side.to_owned();
                    let focus = if side == "yes" {
                        self.run_ui.question_yes.clone()
                    } else {
                        self.run_ui.question_no.clone()
                    };
                    let Some(focus) = focus else {
                        continue;
                    };
                    let other_side = if side == "yes" { "no" } else { "yes" };
                    let weak = cx.entity().downgrade();
                    let on_activate = move |_: &mut Window, cx: &mut gpui::App| {
                        let _ = weak.update(cx, |this, cx| {
                            if this.run_ui.answer_pending.is_some() {
                                return;
                            }
                            this.run_ui.abandon_confirm = None;
                            this.run_ui.multi = vec![side.clone()];
                            this.run_ui.answer_error = None;
                            cx.notify();
                        });
                    };
                    let on_arrow = cx.listener(
                        move |this,
                              _: &KeyDownEvent,
                              _window: &mut Window,
                              cx: &mut Context<Self>| {
                            if this.run_ui.answer_pending.is_some() {
                                return;
                            }
                            this.run_ui.abandon_confirm = None;
                            this.run_ui.multi = vec![other_side.to_owned()];
                            this.run_ui.answer_error = None;
                            cx.stop_propagation();
                            cx.notify();
                        },
                    );
                    option_elements.push(radio_card(
                        selector,
                        label,
                        consequence,
                        picked_here,
                        focus,
                        on_activate,
                        on_arrow,
                    ));
                }
            }
        } else {
            match question.kind.as_str() {
                "select" if !question.options.is_empty() => {
                    for (index, option) in question.options.iter().enumerate() {
                        let picked_here = picked == Some(option.as_str());
                        let choice = option.clone();
                        let weak = cx.entity().downgrade();
                        let on_activate = move |_: &mut Window, cx: &mut gpui::App| {
                            let _ = weak.update(cx, |this, cx| {
                                if this.run_ui.answer_pending.is_some() {
                                    return;
                                }
                                this.run_ui.abandon_confirm = None;
                                this.run_ui.multi.clear();
                                this.run_ui.multi.push(choice.clone());
                                this.run_ui.answer_error = None;
                                cx.notify();
                            });
                        };
                        option_elements.push(option_row(
                            format!("flow-answer-option-{index}"),
                            option,
                            picked_here,
                            false,
                            on_activate,
                        ));
                    }
                }
                "multi" if !question.options.is_empty() => {
                    for (index, option) in question.options.iter().enumerate() {
                        let picked_here = self.run_ui.multi.contains(option);
                        let choice = option.clone();
                        let weak = cx.entity().downgrade();
                        let on_activate = move |_: &mut Window, cx: &mut gpui::App| {
                            let _ = weak.update(cx, |this, cx| {
                                if this.run_ui.answer_pending.is_some() {
                                    return;
                                }
                                this.run_ui.abandon_confirm = None;
                                this.toggle_multi(choice.clone());
                                this.run_ui.answer_error = None;
                                cx.notify();
                            });
                        };
                        option_elements.push(option_row(
                            format!("flow-answer-option-{index}"),
                            option,
                            picked_here,
                            true,
                            on_activate,
                        ));
                    }
                }
                _ => {}
            }
        }
        if !option_elements.is_empty() {
            let as_row = (2..=3).contains(&option_elements.len());
            let mut options = if as_row {
                div()
                    .id("flow-question-options")
                    .flex()
                    .flex_row()
                    .items_stretch()
                    .gap(px(6.))
                    .w_full()
            } else {
                div()
                    .id("flow-question-options")
                    .flex()
                    .flex_col()
                    .gap(px(6.))
                    .w_full()
            };
            if !is_approve {
                options = options
                    .debug_selector(|| "flow-question-options".into())
                    .role(Role::Group)
                    .aria_label("Options");
            }
            for option in option_elements {
                options = options.child(if as_row {
                    div().flex_1().min_w_0().child(option).into_any_element()
                } else {
                    option
                });
            }
            bar = bar.child(options);
        }

        if empty_select {
            // A `select` with an empty `options` list is a question-file
            // configuration error: never invent options or a text fallback.
            let warning = format!(
                "This question file declares kind \"select\" with an empty option list, so Flow cannot write an answer. Add options to {} to continue.",
                question.path.display()
            );
            let question_path = question.path.clone();
            bar = bar.child(
                div()
                    .id("flow-answer-empty-select")
                    .debug_selector(|| "flow-answer-empty-select".into())
                    .role(Role::Status)
                    .aria_label(warning.clone())
                    .test_support()
                    .w_full()
                    .px(px(theme::scaled(12.)))
                    .py(px(theme::scaled(8.)))
                    .rounded(px(6.))
                    .border_1()
                    .border_color(theme::line_strong())
                    .bg(theme::well())
                    .text_size(px(theme::font_sub()))
                    .line_height(relative(1.45))
                    .text_color(theme::CHANGES)
                    .child(warning)
                    .child(
                        div().flex().w_full().pt(px(theme::scaled(6.))).child(
                            div()
                                .id("flow-answer-open-question-file")
                                .debug_selector(|| "flow-answer-open-question-file".into())
                                .role(Role::Button)
                                .aria_label("Open question file")
                                .test_support()
                                .flex()
                                .items_center()
                                .h(px(theme::scaled(26.)))
                                .px(px(8.))
                                .rounded(px(5.))
                                .border_1()
                                .border_color(theme::border_light())
                                .cursor_pointer()
                                .tab_index(0)
                                .focus_visible(|style| {
                                    style.border_color(theme::accent()).bg(theme::raised())
                                })
                                .hover(|style| style.bg(theme::raised()))
                                .text_size(px(theme::font_meta()))
                                .text_color(theme::text())
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    cx.stop_propagation();
                                    this.open_artifact(question_path.clone(), window, cx);
                                }))
                                .child("Open question file"),
                        ),
                    ),
            );
        }

        let helper = if empty_select {
            String::new()
        } else {
            approve_helper(copy.as_ref(), question, selected, plan_prompt)
        };

        let submit_label = match (copy.as_ref(), selected) {
            (Some(copy), Some("yes")) => copy.yes_cta.to_owned(),
            (Some(copy), Some("no")) => copy.no_cta.to_owned(),
            (Some(copy), None) if plan_prompt => copy.no_cta.to_owned(),
            (Some(_), None) => "Choose a side".to_owned(),
            _ => "Answer".to_owned(),
        };
        let question_for_answer = question.clone();
        let needs_side = is_approve && selected.is_none() && !pending && !plan_prompt;
        let on_submit = cx.listener(
            move |this, _, window: &mut Window, cx: &mut Context<Self>| {
                if answer_enabled {
                    this.answer_from_card(question_for_answer.clone(), window, cx);
                } else if needs_side {
                    this.run_ui.answer_error = Some("Choose a side before answering.".to_owned());
                    cx.notify();
                } else if let Some(reason) = disabled_reason {
                    this.run_ui.answer_error = Some(reason.to_owned());
                    cx.notify();
                }
            },
        );
        let answer = probed(
            "flow-answer-submit",
            primary_button(
                "flow-answer-submit-button".to_owned(),
                &submit_label,
                Some("icons/icon-send.svg"),
                answer_enabled,
                on_submit,
            ),
        );

        // The shape decides the input: select and multi answer through their
        // option rows alone (CTA right-aligned); text gets its multi-line area
        // and approve/generic questions keep the single-line field.
        match question.kind.as_str() {
            "select" | "multi" => {
                bar = bar.child(
                    div()
                        .flex()
                        .items_center()
                        .justify_end()
                        .w_full()
                        .pt(px(theme::scaled(10.)))
                        .child(answer),
                );
            }
            "text" => {
                bar = bar.child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(8.))
                        .w_full()
                        .pt(px(theme::scaled(10.)))
                        .child(div().flex_1().min_w_0().child(warpui_kit_core::field::area(
                            "flow-answer-area",
                            &self.answer_area,
                            window,
                            cx,
                        )))
                        .child(answer),
                );
            }
            _ => {
                bar = bar.child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(8.))
                        .w_full()
                        .pt(px(theme::scaled(10.)))
                        .child(div().flex_1().min_w_0().child(warpui_kit_core::field::text(
                            "flow-answer-field",
                            &self.answer_field,
                            window,
                            cx,
                        )))
                        .child(answer),
                );
            }
        }
        if !helper.is_empty() {
            bar = bar.child(
                div()
                    .id("flow-question-helper")
                    .debug_selector(|| "flow-question-helper".into())
                    .role(Role::Status)
                    .aria_label(helper.clone())
                    .test_support()
                    .w_full()
                    .pt(px(theme::scaled(8.)))
                    .text_size(px(theme::font_sub()))
                    .line_height(relative(1.45))
                    .text_color(theme::text_muted())
                    .child(helper),
            );
        }
        if let Some(reason) = disabled_reason {
            bar = bar.child(
                div()
                    .id("flow-answer-reason")
                    .debug_selector(|| "flow-answer-reason".into())
                    .role(Role::Status)
                    .aria_label(reason)
                    .test_support()
                    .w_full()
                    .pt(px(theme::scaled(6.)))
                    .text_size(px(theme::font_sub()))
                    .text_color(theme::text_muted())
                    .child(reason),
            );
        }
        if let Some(error) = &self.run_ui.answer_error {
            bar = bar.child(
                div()
                    .id("flow-answer-error")
                    .debug_selector(|| "flow-answer-error".into())
                    .role(Role::Status)
                    .aria_label(error.clone())
                    .test_support()
                    .pt(px(theme::scaled(6.)))
                    .text_size(px(theme::font_sub()))
                    .text_color(theme::DANGER)
                    .child(error.clone()),
            );
        }
        if pending {
            bar = bar.child(
                div()
                    .id("flow-answer-pending")
                    .debug_selector(|| "flow-answer-pending".into())
                    .role(Role::Status)
                    .aria_label("Answer sent; waiting for the next scan to close the card.")
                    .test_support()
                    .pt(px(theme::scaled(6.)))
                    .text_size(px(theme::font_sub()))
                    .text_color(theme::text_muted())
                    .child("Answer sent; waiting for the next scan to close the card."),
            );
        }

        // The footer tells the truth for the phase: only a host in `Waiting`
        // resumes the run on the answer. A paused host records the answer and
        // leaves the run for Resume; any other host records it too.
        let paused = super::is_paused(run, phase);
        let (footer_selector, footer_copy) = if paused {
            (
                "flow-answer-footer-paused",
                "This run is paused. Your choice is saved; Resume continues the run.",
            )
        } else if phase == Some(Phase::Waiting) {
            (
                "flow-answer-footer-waiting",
                "Your choice is saved and the run continues from here.",
            )
        } else if phase.is_some_and(Phase::is_driving) {
            (
                "flow-answer-footer-driving",
                "Your choice is saved. The run continues at its next boundary.",
            )
        } else {
            (
                "flow-answer-footer-recorded",
                "Your choice is saved. Resume continues the run.",
            )
        };

        let armed = self.run_ui.abandon_confirm.as_ref() == Some(&run.key);
        let key = run.key.clone();
        let issue = run.dir.clone();
        let abandon_label = if armed {
            "Click again to abandon run"
        } else {
            "Abandon run"
        };
        let abandon_weak = cx.entity().downgrade();
        let activate_abandon: ActivateCallback = {
            let key = key.clone();
            let issue = issue.clone();
            Rc::new(move |_window: &mut Window, cx: &mut gpui::App| {
                let _ = abandon_weak.update(cx, |this, cx| {
                    if this.run_ui.abandon_confirm.as_ref() == Some(&key) {
                        this.abandon_run(issue.clone(), cx);
                    } else {
                        this.run_ui.abandon_confirm = Some(key.clone());
                        cx.notify();
                    }
                });
            })
        };
        let abandon_click = activate_abandon.clone();
        let abandon_color = if armed {
            theme::DANGER
        } else {
            theme::text_muted()
        };
        let abandon = div()
            .id("flow-run-card-abandon-button")
            .debug_selector(|| "flow-run-card-abandon".into())
            .a11y_button(abandon_label.to_owned())
            .test_support()
            .flex_shrink_0()
            .flex()
            .items_center()
            .gap(px(5.))
            .h(px(theme::scaled(24.)))
            .px(px(theme::scaled(6.)))
            .rounded(px(theme::scaled(5.)))
            .cursor_pointer()
            // After the answer controls: the bar's first Tab stop remains
            // the choice, while the quiet abandon stays reachable.
            .tab_index(1)
            .focus_visible(|style| style.bg(theme::raised()))
            .hover(|style| style.bg(theme::raised()))
            .text_size(px(theme::font_sub()))
            .text_color(abandon_color)
            .when(armed, |button| button.bg(theme::danger_bg()))
            .on_click(move |_, window, cx| abandon_click(window, cx))
            .on_key_down(move |event: &KeyDownEvent, window, cx| {
                if matches!(event.keystroke.key.as_str(), "enter" | "space" | " ") {
                    window.prevent_default();
                    cx.stop_propagation();
                    activate_abandon(window, cx);
                }
            })
            .child(icon(
                "icons/icon-close.svg",
                px(theme::icon_tiny()),
                abandon_color,
            ))
            .child(abandon_label.to_owned());

        bar.child(
            div()
                .flex()
                .items_center()
                .gap(px(8.))
                .w_full()
                .pt(px(theme::scaled(4.)))
                .pb(px(theme::scaled(10.)))
                .child(
                    div()
                        .id("flow-answer-footer")
                        .debug_selector(move || footer_selector.into())
                        .role(Role::Status)
                        .aria_label(footer_copy)
                        .test_support()
                        .flex_1()
                        .min_w_0()
                        .text_size(px(theme::font_micro()))
                        .line_height(relative(1.45))
                        .text_color(theme::text_dim())
                        .child(footer_copy),
                )
                .child(abandon),
        )
        .into_any_element()
    }

    // ---- answering ----------------------------------------------------------

    /// The answer the card's primary sends: for an approval the chosen literal
    /// `yes`/`no` (plus the optional `: note`), for a `select` the chosen
    /// option, for a `multi` the ticked options in declaration order separated
    /// by commas, for a `text` the trimmed text area, and for a harness
    /// free-text question the old generic contract.
    fn answer_from_card(
        &mut self,
        question: Question,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let typed = self.answer_field.read(cx).value().trim().to_owned();
        match question.kind.as_str() {
            "approve" => {
                let side = match approve_side(&question, &self.run_ui.multi) {
                    Some(side) => side.to_owned(),
                    None if gate_kind(&question) == GateKind::Plan && !typed.is_empty() => {
                        "no".to_owned()
                    }
                    None => {
                        self.run_ui.answer_error =
                            Some("Choose a side before answering.".to_owned());
                        cx.notify();
                        return;
                    }
                };
                let answer = if typed.is_empty() {
                    side
                } else {
                    format!("{side}: {typed}")
                };
                self.run_ui.abandon_confirm = None;
                self.submit_answer(question, answer, window, cx);
            }
            "select" => {
                let Some(option) = picked_option(&question, &self.run_ui.multi).map(str::to_owned)
                else {
                    self.run_ui.answer_error =
                        Some("Choose an option before answering.".to_owned());
                    cx.notify();
                    return;
                };
                self.run_ui.abandon_confirm = None;
                self.submit_answer(question, option, window, cx);
            }
            "multi" => {
                // The canonical answer lists the ticked options in declaration
                // order, not the order they were clicked.
                let picked: Vec<String> = question
                    .options
                    .iter()
                    .filter(|option| self.run_ui.multi.contains(option))
                    .cloned()
                    .collect();
                if picked.is_empty() {
                    self.run_ui.answer_error =
                        Some("Choose at least one option before answering.".to_owned());
                    cx.notify();
                    return;
                }
                self.run_ui.abandon_confirm = None;
                self.submit_answer(question, picked.join(", "), window, cx);
            }
            "text" => {
                let answer = self.answer_area.read(cx).value().trim().to_owned();
                if answer.is_empty() {
                    self.run_ui.answer_error = Some("Write an answer before answering.".to_owned());
                    cx.notify();
                    return;
                }
                if let Some(reason) = text_answer_limit_reason(&self.answer_area.read(cx).value()) {
                    self.run_ui.answer_error = Some(reason.to_owned());
                    cx.notify();
                    return;
                }
                self.run_ui.abandon_confirm = None;
                self.submit_answer(question, answer, window, cx);
            }
            _ => {
                let picked: Vec<String> = self
                    .run_ui
                    .multi
                    .iter()
                    .filter(|choice| question.options.iter().any(|option| option == *choice))
                    .cloned()
                    .collect();
                let answer = if !typed.is_empty() {
                    typed
                } else {
                    picked.first().cloned().unwrap_or_default()
                };
                if answer.trim().is_empty() {
                    self.run_ui.answer_error =
                        Some("Pick an option or write an answer.".to_owned());
                    cx.notify();
                    return;
                }
                self.run_ui.abandon_confirm = None;
                self.submit_answer(question, answer, window, cx);
            }
        }
    }

    /// Tick or untick one `multi` choice.
    fn toggle_multi(&mut self, label: String) {
        if let Some(index) = self.run_ui.multi.iter().position(|choice| choice == &label) {
            self.run_ui.multi.remove(index);
        } else {
            self.run_ui.multi.push(label);
        }
    }

    // ---- the Open brief overlay ---------------------------------------------

    /// Open the read-only brief for `question`, pushing the plain Run view so
    /// every close path consumes exactly that one history step.
    pub(crate) fn open_brief(
        &mut self,
        question: Question,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.run_ui.brief.is_some() {
            return;
        }
        let Some(key) = self.selected_run.clone() else {
            return;
        };
        let Some(run) = self.snapshot.find(&key).cloned() else {
            return;
        };
        let Some(scope) = brief_scope(&question) else {
            return;
        };
        self.push_history();
        self.begin_brief(run, question, scope, window, cx);
    }

    /// Reopen the brief of the restored view's open question without pushing
    /// history: the Back stack already consumed or restored the entry.
    pub(crate) fn restore_brief(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.run_ui.brief.is_some() {
            return;
        }
        let Some(key) = self.selected_run.clone() else {
            return;
        };
        let Some(run) = self.snapshot.find(&key).cloned() else {
            return;
        };
        let Some(question) = run.question.clone() else {
            return;
        };
        let Some(scope) = brief_scope(&question) else {
            return;
        };
        self.begin_brief(run, question, scope, window, cx);
    }

    fn begin_brief(
        &mut self,
        run: Run,
        question: Question,
        scope: BriefScope,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let token = self.brief_reads.begin();
        self.run_ui.brief = Some(BriefState::new(&run, &question, scope));
        window.focus(&self.brief_focus, cx);
        let repo = run.key.repo.clone();
        let issue = run.dir.clone();
        let task_numbers: Vec<u32> = run.task_rows.iter().map(|task| task.number).collect();
        let question_path = question.path.clone();
        let read_run = run.clone();
        cx.spawn(async move |this, cx| {
            let fetch = cx
                .background_executor()
                .spawn(async move {
                    let folder = document::read_folder(&issue);
                    let mut tasks = Vec::new();
                    if scope == BriefScope::Result {
                        for number in task_numbers {
                            tasks.push((
                                number,
                                task_read::read_task(&repo, &issue, number, &read_run),
                            ));
                        }
                    }
                    BriefFetch { folder, tasks }
                })
                .await;
            let _ = this.update(cx, |this, cx| {
                let current = this.brief_reads.is_current(token)
                    && this
                        .run_ui
                        .brief
                        .as_ref()
                        .is_some_and(|brief| brief.question_path == question_path);
                if !current {
                    return;
                }
                if let Some(brief) = this.run_ui.brief.as_mut() {
                    brief.adopt(fetch);
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    /// Close the brief and consume its history entry, through ×, Esc, scrim or
    /// Close. A guard makes a second close in the same click a no-op.
    pub(crate) fn close_brief(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.run_ui.brief.take().is_none() {
            return;
        }
        let before = self.history.len();
        self.go_back(window, cx);
        if self.history.len() == before {
            window.focus(&self.run_focus, cx);
        }
        cx.notify();
    }

    /// The footer's Open in Documents: consume the brief's history step, then
    /// open the same real file in the Documents tab through the shared reader.
    pub(crate) fn open_brief_document(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(target) = self
            .run_ui
            .brief
            .as_ref()
            .and_then(|brief| brief.open_target.clone())
        else {
            return;
        };
        if self.run_ui.brief.take().is_some() {
            let before = self.history.len();
            self.go_back(window, cx);
            if self.history.len() == before {
                window.focus(&self.run_focus, cx);
            }
        }
        self.open_artifact(target, window, cx);
    }

    /// The Open brief dialog: a centred, read-only card over the window. It
    /// carries real files and their provenance, never an answer form.
    pub(crate) fn render_brief(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let Some(run_key) = self
            .run_ui
            .brief
            .as_ref()
            .map(|brief| brief.run_key.clone())
        else {
            return div().into_any_element();
        };
        let (title, content, open_target) = {
            let Some(brief) = self.run_ui.brief.as_mut() else {
                return div().into_any_element();
            };
            let title = brief.scope.title().to_owned();
            let provenance = format!(
                "Read live from {} · flow {} · asked by {}",
                store::display_path(&brief.issue),
                brief.workflow,
                brief.asked_by
            );
            let mut body = div()
                .id("flow-brief-body")
                .debug_selector(|| "flow-brief-body".into())
                .flex()
                .flex_col()
                .gap(px(theme::scaled(14.)))
                .flex_1()
                .min_h_0()
                .overflow_y_scroll()
                .px(px(theme::scaled(16.)))
                .py(px(theme::scaled(14.)));
            body = body.child(
                div()
                    .id("flow-brief-provenance")
                    .debug_selector(|| "flow-brief-provenance".into())
                    .role(Role::Status)
                    .aria_label(provenance.clone())
                    .test_support()
                    .text_size(px(theme::font_sub()))
                    .text_color(theme::text_muted())
                    .child(provenance.clone()),
            );
            if let Some(error) = &brief.error {
                body = body.child(brief_line(
                    "flow-brief-error".to_owned(),
                    format!("Could not read the issue folder: {error}"),
                ));
            }
            if brief.loading && brief.files.is_empty() && brief.changes.is_empty() {
                body = body.child(brief_line(
                    "flow-brief-loading".to_owned(),
                    "Reading the issue folder…".to_owned(),
                ));
            }
            let base_dir = Some(brief.issue.clone());
            for (index, file) in brief.files.iter_mut().enumerate() {
                let relative = file.relative.clone();
                let source = file.text.clone();
                let editor = ensure_document(
                    &mut file.slot,
                    &run_key,
                    source,
                    base_dir.clone(),
                    window,
                    cx,
                );
                let mut section = div()
                    .id(SharedString::from(format!("flow-brief-file-{index}")))
                    .debug_selector({
                        let selector = format!("flow-brief-file-{index}");
                        move || selector.clone()
                    })
                    .flex()
                    .flex_col()
                    .gap(px(6.))
                    .w_full()
                    .min_w_0()
                    .child(
                        div()
                            .id(SharedString::from(format!("flow-brief-file-title-{index}")))
                            .debug_selector({
                                let selector = format!("flow-brief-file-title-{index}");
                                move || selector.clone()
                            })
                            .role(Role::Heading)
                            .aria_label(relative.clone())
                            .test_support()
                            .text_size(px(theme::font_body()))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(theme::text())
                            .child(relative.clone()),
                    );
                if let Some(editor) = editor {
                    section = section.child(
                        div()
                            .debug_selector({
                                let selector = format!("flow-brief-file-body-{index}");
                                move || selector.clone()
                            })
                            .w_full()
                            .min_w_0()
                            .text_size(px(theme::font_meta()))
                            .text_color(theme::text_dim())
                            .child(warpui_kit_markdown::render_read_only_document_in_card(
                                &editor, cx,
                            )),
                    );
                }
                body = body.child(section);
            }
            if brief.scope == BriefScope::Result {
                let mut section = div()
                    .id("flow-brief-changes")
                    .debug_selector(|| "flow-brief-changes".into())
                    .flex()
                    .flex_col()
                    .gap(px(6.))
                    .w_full()
                    .child(
                        div()
                            .id("flow-brief-changes-heading")
                            .role(Role::Heading)
                            .aria_label("Changed files")
                            .test_support()
                            .text_size(px(theme::font_body()))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(theme::text())
                            .child("Changed files"),
                    );
                for (index, change) in brief.changes.iter().enumerate() {
                    section = section.child(
                        div()
                            .id(SharedString::from(format!("flow-brief-change-{index}")))
                            .debug_selector({
                                let selector = format!("flow-brief-change-{index}");
                                move || selector.clone()
                            })
                            .role(Role::Status)
                            .aria_label(change.path.clone())
                            .aria_description(change.description())
                            .test_support()
                            .flex()
                            .flex_col()
                            .gap(px(2.))
                            .w_full()
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(8.))
                                    .child(
                                        div()
                                            .font_family(theme::code_font())
                                            .text_size(px(theme::font_meta()))
                                            .text_color(theme::text())
                                            .child(change.path.clone()),
                                    )
                                    .child(
                                        div()
                                            .text_size(px(theme::font_sub()))
                                            .text_color(theme::text_muted())
                                            .child(change.stats()),
                                    ),
                            )
                            .child(
                                div()
                                    .text_size(px(theme::font_sub()))
                                    .text_color(theme::text_muted())
                                    .child(change.provenance()),
                            ),
                    );
                }
                body = body.child(section);
            }
            for (index, note) in brief.notes.iter().enumerate() {
                body = body.child(brief_line(format!("flow-brief-note-{index}"), note.clone()));
            }
            let target = brief.open_target.clone();
            (title, body, target)
        };

        let close_button_click = cx.listener(|this, _, window, cx| {
            cx.stop_propagation();
            this.close_brief(window, cx);
        });
        let close_x_click = cx.listener(|this, _, window, cx| {
            cx.stop_propagation();
            this.close_brief(window, cx);
        });
        let open_click = cx.listener(move |this, _, window, cx| {
            cx.stop_propagation();
            this.open_brief_document(window, cx);
        });

        let title_el = div()
            .flex_1()
            .min_w_0()
            .flex()
            .flex_col()
            .gap(px(2.))
            .child(
                div()
                    .id("flow-brief-title")
                    .debug_selector(|| "flow-brief-title".into())
                    .role(Role::Heading)
                    .aria_label(title.clone())
                    .test_support()
                    .text_size(px(theme::font_brand()))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(theme::text())
                    .child(title.clone()),
            );
        let header = shell::dialog_header_element(
            title_el,
            warpui_kit_core::controls::quiet_close("flow-brief-x-button", "Close the brief")
                .debug_selector(|| "flow-brief-x".into())
                .on_click(close_x_click),
        );

        let footer = shell::dialog_footer(
            div()
                .w_full()
                .flex()
                .items_center()
                .gap_2()
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .text_size(px(theme::font_sub()))
                        .text_color(theme::text_muted())
                        .child("Read-only · answers stay on the card"),
                )
                .child(ghost_button(
                    "flow-brief-close".to_owned(),
                    "Close",
                    None,
                    false,
                    0,
                    close_button_click,
                ))
                .child(probed(
                    "flow-brief-open-documents",
                    primary_button(
                        "flow-brief-open-documents-button".to_owned(),
                        "Open in Documents",
                        None,
                        open_target.is_some(),
                        open_click,
                    ),
                )),
        );

        shell::dialog_scrim()
            .id("flow-brief")
            .debug_selector(|| "flow-brief".into())
            .role(Role::Dialog)
            .aria_label(title)
            .on_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                if event.keystroke.key == "escape" {
                    cx.stop_propagation();
                    this.close_brief(window, cx);
                }
            }))
            .on_click(cx.listener(|this, _, window, cx| {
                cx.stop_propagation();
                this.close_brief(window, cx);
            }))
            .child(
                shell::dialog_card()
                    .id("flow-brief-card")
                    .debug_selector(|| "flow-brief-card".into())
                    .track_focus(&self.brief_focus)
                    .occlude()
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .w(px(theme::scaled(820.)))
                    .max_w(relative(1.))
                    .max_h(relative(0.92))
                    .child(header)
                    .child(content)
                    .child(footer),
            )
            .into_any_element()
    }
}

/// One full-width option in the generic (non-approval) question controls.
/// The picked row takes the accent edge and wash and a leading check; every
/// row keeps the 16 px slot so the text cannot move when the pick changes.
fn option_row(
    selector: String,
    label: &str,
    picked: bool,
    multi: bool,
    on_activate: impl Fn(&mut Window, &mut gpui::App) + 'static,
) -> AnyElement {
    let activate: ActivateCallback = Rc::new(on_activate);
    let row = div()
        .id(SharedString::from(format!("{selector}-row")))
        .debug_selector(move || selector.clone())
        .flex()
        .items_start()
        .gap(px(9.))
        .w_full()
        .min_h(shell::control_height())
        .px(px(theme::scaled(12.)))
        .py(px(theme::scaled(10.)))
        .rounded(px(6.))
        .border_1()
        .border_color(if picked {
            theme::accent()
        } else {
            theme::hairline()
        })
        .bg(if picked {
            theme::accent_soft()
        } else {
            theme::well()
        })
        .text_size(px(theme::font_control()))
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(theme::text())
        .cursor_pointer()
        .tab_index(0)
        .focus_visible(move |style| {
            if picked {
                style.bg(theme::raised())
            } else {
                style.border_color(theme::accent()).bg(theme::raised())
            }
        })
        .hover(move |style| {
            if picked {
                style.bg(theme::accent_soft())
            } else {
                style.bg(theme::raised())
            }
        })
        .on_click(move |_, window, cx| activate(window, cx))
        // The empty state is an outline — a circle for one answer, a square for
        // several — and the picked one carries an inset accent dot.
        .child(radio_marker(picked, multi))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .pt(px(theme::scaled(1.)))
                .line_height(relative(1.45))
                .child(label.to_owned()),
        );
    // AT sees a checkbox group for `multi` and a single-choice radio group for
    // `select`; the row carries its own label and checked state.
    let row = row
        .role(if multi {
            Role::CheckBox
        } else {
            Role::RadioButton
        })
        .aria_label(label.to_owned())
        .aria_toggled(if picked {
            gpui::Toggled::True
        } else {
            gpui::Toggled::False
        });
    row.test_support().into_any_element()
}

/// One radio-choice card of an approval: a leading radio ring or check, the
/// real label and its consequence. The selected card takes the accent edge.
fn radio_card(
    selector: &'static str,
    label: &str,
    consequence: &str,
    picked: bool,
    focus: gpui::FocusHandle,
    on_activate: impl Fn(&mut Window, &mut gpui::App) + 'static,
    on_arrow: impl Fn(&KeyDownEvent, &mut Window, &mut gpui::App) + 'static,
) -> AnyElement {
    let consequence_label = consequence.to_owned();
    let activate: ActivateCallback = Rc::new(on_activate);
    let click_activate = activate.clone();
    div()
        .id(SharedString::from(format!("{selector}-card")))
        .debug_selector(move || selector.to_owned())
        .role(Role::RadioButton)
        .aria_label(label.to_owned())
        .aria_description(consequence.to_owned())
        .track_focus(&focus)
        .aria_toggled(if picked {
            gpui::Toggled::True
        } else {
            gpui::Toggled::False
        })
        .test_support()
        .flex()
        .items_start()
        .gap(px(9.))
        .w_full()
        .px(px(theme::scaled(12.)))
        .py(px(theme::scaled(10.)))
        .rounded(px(6.))
        .border_1()
        .border_color(if picked {
            theme::accent()
        } else {
            theme::hairline()
        })
        .bg(if picked {
            theme::accent_soft()
        } else {
            theme::well()
        })
        .cursor_pointer()
        .tab_index(0)
        .focus_visible(move |style| {
            if picked {
                style.bg(theme::raised())
            } else {
                style.border_color(theme::accent()).bg(theme::raised())
            }
        })
        .hover(move |style| {
            if picked {
                style.bg(theme::accent_soft())
            } else {
                style.bg(theme::raised())
            }
        })
        .on_click(move |_, window, cx| click_activate(window, cx))
        .on_key_down(
            move |event: &KeyDownEvent, window: &mut Window, cx: &mut gpui::App| {
                if matches!(
                    event.keystroke.key.as_str(),
                    "up" | "down" | "left" | "right"
                ) {
                    on_arrow(event, window, cx);
                } else if matches!(event.keystroke.key.as_str(), "enter" | "space" | " ") {
                    window.prevent_default();
                    cx.stop_propagation();
                    activate(window, cx);
                }
            },
        )
        .child(radio_marker(picked, false))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .gap(px(2.))
                .child(
                    div()
                        .text_size(px(theme::font_meta()))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(theme::text())
                        .child(label.to_owned()),
                )
                .when(!consequence.is_empty(), |column| {
                    column.child(
                        div()
                            .id(SharedString::from(format!("{selector}-consequence")))
                            .debug_selector({
                                let selector = format!("{selector}-consequence");
                                move || selector.clone()
                            })
                            .role(Role::Status)
                            .aria_label(consequence_label)
                            .test_support()
                            .text_size(px(theme::font_micro()))
                            .line_height(relative(1.45))
                            .text_color(theme::text_muted())
                            .child(
                                div()
                                    .flex()
                                    .items_start()
                                    .gap(px(4.))
                                    .child(div().flex_shrink_0().mt(px(theme::scaled(3.))).child(
                                        icon(
                                            "icons/icon-arrow-right.svg",
                                            px(theme::scaled(12.)),
                                            theme::text_muted(),
                                        ),
                                    ))
                                    .child(
                                        div()
                                            .flex_1()
                                            .min_w_0()
                                            .whitespace_normal()
                                            .child(consequence.to_owned()),
                                    ),
                            ),
                    )
                }),
        )
        .into_any_element()
}

/// The radio (or checkbox) mark of one choice: a 16 px outline with an inset
/// accent dot when picked. It is decorative; the surrounding row/card carries
/// the radio role, name and toggled state.
type ActivateCallback = Rc<dyn Fn(&mut Window, &mut gpui::App)>;

fn radio_marker(picked: bool, multi: bool) -> AnyElement {
    div()
        .flex_shrink_0()
        .mt(px(theme::scaled(2.)))
        .flex()
        .items_center()
        .justify_center()
        .size(px(theme::scaled(16.)))
        .when(multi, |marker| marker.rounded(px(3.)))
        .when(!multi, |marker| marker.rounded_full())
        .border_1()
        .border_color(if picked {
            theme::accent()
        } else {
            theme::line_strong()
        })
        .bg(theme::well())
        .when(picked, |marker| {
            marker.child(
                div()
                    .size(px(theme::scaled(8.)))
                    .when(multi, |dot| dot.rounded(px(2.)))
                    .when(!multi, |dot| dot.rounded_full())
                    .bg(theme::accent()),
            )
        })
        .into_any_element()
}

/// One muted reading line in the brief (loading, error or a missing-evidence
/// note).
fn brief_line(selector: String, text: String) -> AnyElement {
    div()
        .id(SharedString::from(selector.clone()))
        .debug_selector(move || selector.clone())
        .role(Role::Status)
        .aria_label(text.clone())
        .test_support()
        .text_size(px(theme::font_sub()))
        .line_height(relative(1.45))
        .text_color(theme::text_muted())
        .child(text)
        .into_any_element()
}

/// The generic question's option pick, when the question actually offers it.
fn picked_option<'a>(question: &'a Question, picked: &'a [String]) -> Option<&'a str> {
    if question.kind == "multi" || question.kind == "approve" {
        return None;
    }
    picked
        .iter()
        .map(String::as_str)
        .find(|choice| question.options.iter().any(|option| option == choice))
}

/// The question's markdown without its leading `# ` heading: the card already
/// shows the question's real title, so rendering it again from the document
/// would duplicate it.
pub(super) fn question_markdown(body: &str) -> String {
    let mut out = String::new();
    let mut seen_content = false;
    for line in body.lines() {
        if !seen_content {
            let trimmed = line.trim();
            if trimmed.is_empty() {
                continue;
            }
            seen_content = true;
            if trimmed.starts_with("# ") {
                continue;
            }
        }
        out.push_str(line);
        out.push('\n');
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn plan_question() -> Question {
        Question {
            path: PathBuf::from("/tmp/spec.md"),
            kind: "approve".to_owned(),
            title: "Approve the plan?".to_owned(),
            body: String::new(),
            asked_by: "approve-plan".to_owned(),
            task: None,
            options: Vec::new(),
        }
    }

    fn plan_copy() -> ApproveCopy {
        ApproveCopy {
            body: "",
            yes_label: "Approve",
            yes_consequence: String::new(),
            yes_cta: "Approve",
            no_label: "Reject",
            no_consequence: String::new(),
            no_cta: "Reject",
            helper: "What should analyze change? Sending this rejects the plan.",
        }
    }

    #[test]
    fn human_question_title_names_shipped_gates_and_strips_prefix() {
        let plan = plan_question();
        assert_eq!(human_question_title(&plan), "Plan approval");

        let mut result = plan.clone();
        result.asked_by = "approve-result".to_owned();
        result.title = "Question 01: approve-result".to_owned();
        assert_eq!(human_question_title(&result), "Result approval");

        let mut typed = plan.clone();
        typed.kind = "select".to_owned();
        typed.asked_by = "choose-target".to_owned();
        typed.title = "Question 12: Which target should ship?".to_owned();
        assert_eq!(human_question_title(&typed), "Which target should ship?");

        typed.title = "Which target should ship?".to_owned();
        assert_eq!(human_question_title(&typed), "Which target should ship?");
    }

    #[test]
    fn strip_question_number_prefix_is_utf8_safe() {
        assert_eq!(
            strip_question_number_prefix("Question 3:  Hedef hangisi?"),
            "Hedef hangisi?"
        );
        assert_eq!(
            strip_question_number_prefix("Questionnaire: keep"),
            "Questionnaire: keep"
        );
        assert_eq!(strip_question_number_prefix("Question 1:"), "Question 1:");
        assert_eq!(
            strip_question_number_prefix("Ş_question 1: keep"),
            "Ş_question 1: keep"
        );
    }

    #[test]
    fn approve_helper_warns_until_yes_is_picked() {
        let question = plan_question();
        let copy = plan_copy();
        // Typing a plan prompt (`selected = None`, non-empty text -> plan_prompt
        // true) must NOT silence the rejection warning.
        let typed_prompt = approve_helper(Some(&copy), &question, None, true);
        assert!(!typed_prompt.is_empty());
        assert_eq!(typed_prompt, copy.helper);
        // Unpicked and clean, `no` picked, and prompt=false with no selection
        // all keep the warning.
        assert_eq!(
            approve_helper(Some(&copy), &question, None, false),
            copy.helper
        );
        assert_eq!(
            approve_helper(Some(&copy), &question, Some("no"), false),
            copy.helper
        );
        // Picking `yes` is the only state that silences it.
        assert_eq!(
            approve_helper(Some(&copy), &question, Some("yes"), false),
            ""
        );
        assert_eq!(
            approve_helper(Some(&copy), &question, Some("yes"), true),
            ""
        );
    }

    #[test]
    fn text_answer_limit_counts_characters_not_bytes() {
        let max = "a".repeat(MAX_TEXT_ANSWER_CHARS);
        assert_eq!(text_answer_limit_reason(&max), None);
        let over = "é".repeat(MAX_TEXT_ANSWER_CHARS + 1);
        assert!(text_answer_limit_reason(&over).is_some());
        assert_eq!(
            text_answer_limit_reason(&over).map(|reason| reason.to_owned()),
            Some(
                "Answers are limited to 4,000 characters; shorten the answer before sending"
                    .to_owned()
            )
        );
    }
}
