//! The persistent Waiting on you card and the Open brief dialog.
//!
//! When a run has an open question, [`FlowApp::render_waiting_card`] draws the
//! one card the Run tab keeps above the selected-step detail for every
//! selection. The card carries the real question's title and explanation, its
//! controls, an optional note, the primary Answer, a helper and Abandon; gate
//! stats, evidence and the step record stay below it in the main column.
//!
//! Engine approval questions (`kind: approve`) are two radio-choice cards with
//! real labels and consequences, and the primary button writes the literal
//! `yes` or `no` the engine reads (plus an optional `: note`). A note alone is
//! never an approval. The two shipped human gates get their approved copy;
//! other approvals derive their consequence text from the pinned graph.
//! Non-approval kinds keep the existing generic controls.
//!
//! The Open brief dialog is the read-only evidence behind the two shipped
//! gates: real planning documents for `approve-plan`, `summary.md` and the
//! real changed files for `approve-result`, read live through the shared
//! [`document`] and [`task_read`] readers. It carries no answer form, closes
//! through one history step by ×, Esc, scrim, Close or Back, and its footer
//! opens the same document in Documents.

use std::path::PathBuf;

use gpui::prelude::*;
use gpui::{
    AnyElement, Context, Entity, FontWeight, KeyDownEvent, MouseButton, Role, SharedString, Window,
    div, px, relative,
};
use gpui_kit::TestSupportExt as _;
use warp_flow_core::graph::Trigger;
use warpui_kit_core::{A11y as _, icon, shell};
use warpui_kit_markdown::LiveEditorState;

use crate::host::Phase;
use crate::store::{self, Question, Run, RunKey};
use crate::theme;
use crate::ui::document::{self, DocumentKind, FolderRead};
use crate::ui::task_read::{self, TaskRead};
use crate::ui::window::{DocSlot, FlowApp, ensure_document, tag};

use super::{ghost_button, primary_button, probed};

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
            yes_label: "Approve the plan",
            yes_consequence: "Starts coding the tasks in the plan.".to_owned(),
            yes_cta: "Approve and start coding",
            no_label: "Send it back with notes",
            no_consequence: "Sends the run back to analyze with your note.".to_owned(),
            no_cta: "Send back to analyze",
            helper: "Nothing moves until you answer.",
        },
        GateKind::Result => ApproveCopy {
            yes_label: "Approve the result",
            yes_consequence: "Accepts the result and starts cleanup.".to_owned(),
            yes_cta: "Approve result",
            no_label: "Hold the result",
            no_consequence: "Blocks the run and keeps the worktrees.".to_owned(),
            no_cta: "Hold the run",
            helper: "Approving starts cleanup and holding keeps the worktrees.",
        },
        GateKind::Other => {
            let (yes, no) = graph_consequences(run, question);
            ApproveCopy {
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

impl FlowApp {
    // ---- the waiting question card -----------------------------------------

    /// The one persistent Waiting on you card: the real question, its
    /// controls, the note field, the primary Answer, the helper and Abandon.
    pub(super) fn render_waiting_card(
        &self,
        run: &Run,
        question: &Question,
        body: Option<&Entity<LiveEditorState>>,
        phase: Option<Phase>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let is_approve = question.kind == "approve";
        let selected = approve_side(question, &self.run_ui.multi);
        let pending = self.run_ui.answer_pending.as_ref() == Some(&question.path);
        let typed = self.answer_field.read(cx).value().to_string();
        let picked = picked_option(question, &self.run_ui.multi);
        let ticked = self
            .run_ui
            .multi
            .iter()
            .any(|choice| question.options.iter().any(|option| option == choice));
        let copy = is_approve.then(|| approve_copy(run, question));
        let answer_enabled = if is_approve {
            selected.is_some() && !pending
        } else {
            !pending && (picked.is_some() || ticked || !typed.trim().is_empty())
        };

        let mut head = div()
            .flex()
            .items_center()
            .gap(px(8.))
            .child(icon(
                "icons/icon-shield.svg",
                px(theme::icon_small()),
                theme::CHANGES,
            ))
            .child(
                div()
                    .id("flow-question-heading")
                    .debug_selector(|| "flow-question-heading".into())
                    .role(Role::Status)
                    .aria_label("Waiting on you")
                    .test_support()
                    .text_size(px(theme::font_body()))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(theme::text())
                    .child("Waiting on you"),
            );
        // Several open questions arrive when a per-task question asks one per
        // task: the card answers the first and names how many are behind it.
        let total = run.open_questions.len();
        if total > 1 {
            let position = run
                .open_questions
                .iter()
                .position(|open| open.path == question.path)
                .map_or(1, |index| index + 1);
            head = head.child(
                div()
                    .debug_selector(|| "flow-question-count".into())
                    .child(tag(format!("{position} of {total}"))),
            );
        }
        head = head.child(div().flex_1());
        if brief_scope(question).is_some() {
            let question = question.clone();
            head = head.child(
                div()
                    .id("flow-question-brief-button")
                    .debug_selector(|| "flow-question-brief".into())
                    .role(Role::Button)
                    .aria_label("Open brief")
                    .test_support()
                    .flex_shrink_0()
                    .cursor_pointer()
                    .rounded(px(6.))
                    .px(px(8.))
                    .py(px(4.))
                    .text_size(px(theme::font_control()))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(theme::accent_ink())
                    .hover(|style| style.bg(theme::accent_soft()))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        cx.stop_propagation();
                        this.open_brief(question.clone(), window, cx);
                    }))
                    .child("Open brief"),
            );
        }

        let mut card = div()
            .id("flow-run-question-card")
            .debug_selector(|| "flow-run-question".into())
            .flex()
            .flex_col()
            .w_full()
            .rounded(px(8.))
            .border_1()
            .border_color(theme::CHANGES)
            .bg(theme::surface())
            .px(px(14.))
            .py(px(12.))
            .child(head)
            .child(
                div()
                    .id("flow-question-title")
                    .debug_selector(|| "flow-question-title".into())
                    .role(Role::Heading)
                    .aria_label(question.title.clone())
                    .test_support()
                    .mt(px(8.))
                    .text_size(px(theme::font_body()))
                    .font_weight(FontWeight::SEMIBOLD)
                    .line_height(relative(1.43))
                    .text_color(theme::text())
                    .child(question.title.clone()),
            );

        if let Some(body) = body {
            card = card.child(
                div()
                    .debug_selector(|| "flow-question-explanation".into())
                    .mt(px(6.))
                    .text_size(px(theme::font_meta()))
                    .line_height(relative(1.43))
                    .text_color(theme::text_muted())
                    .child(warpui_kit_core::text_menu::attach(
                        "flow-run-question-menu",
                        warpui_kit_markdown::render_read_only_document_in_card(body, cx),
                        warpui_kit_core::text_menu::focus(cx),
                        Some("Ctrl C".into()),
                    )),
            );
        }

        let mut options = div().mt(px(10.)).flex().flex_col().gap(px(8.)).w_full();
        let mut has_options = false;
        if is_approve {
            has_options = true;
            let copy = copy.as_ref().expect("an approval has its copy");
            for (side, label, consequence, selector) in [
                (
                    "yes",
                    copy.yes_label,
                    copy.yes_consequence.as_str(),
                    "flow-answer-yes",
                ),
                (
                    "no",
                    copy.no_label,
                    copy.no_consequence.as_str(),
                    "flow-answer-no",
                ),
            ] {
                let picked_here = selected == Some(side);
                let side = side.to_owned();
                let on_click = cx.listener(
                    move |this, _, _window: &mut Window, cx: &mut Context<Self>| {
                        if this.run_ui.answer_pending.is_some() {
                            return;
                        }
                        this.run_ui.abandon_confirm = None;
                        this.run_ui.multi = vec![side.clone()];
                        this.run_ui.answer_error = None;
                        cx.notify();
                    },
                );
                options = options.child(radio_card(
                    selector,
                    label,
                    consequence,
                    picked_here,
                    on_click,
                ));
            }
        } else {
            match question.kind.as_str() {
                "select" if !question.options.is_empty() => {
                    has_options = true;
                    for (index, option) in question.options.iter().enumerate() {
                        let picked_here = picked == Some(option.as_str());
                        let question = question.clone();
                        let choice = option.clone();
                        let on_click = cx.listener(
                            move |this, _, window: &mut Window, cx: &mut Context<Self>| {
                                if this.run_ui.answer_pending.is_some() {
                                    return;
                                }
                                this.run_ui.abandon_confirm = None;
                                this.run_ui.multi.clear();
                                this.run_ui.multi.push(choice.clone());
                                this.submit_answer(question.clone(), choice.clone(), window, cx);
                            },
                        );
                        options = options.child(option_row(
                            format!("flow-answer-option-{index}"),
                            option,
                            picked_here,
                            false,
                            on_click,
                        ));
                    }
                }
                "multi" if !question.options.is_empty() => {
                    has_options = true;
                    for (index, option) in question.options.iter().enumerate() {
                        let picked_here = self.run_ui.multi.contains(option);
                        let choice = option.clone();
                        let on_click = cx.listener(
                            move |this, _, _window: &mut Window, cx: &mut Context<Self>| {
                                if this.run_ui.answer_pending.is_some() {
                                    return;
                                }
                                this.run_ui.abandon_confirm = None;
                                this.toggle_multi(choice.clone());
                                cx.notify();
                            },
                        );
                        options = options.child(option_row(
                            format!("flow-answer-option-{index}"),
                            option,
                            picked_here,
                            true,
                            on_click,
                        ));
                    }
                }
                _ => {}
            }
        }
        if has_options {
            card = card.child(options);
        }

        let helper = copy.as_ref().map_or_else(
            || generic_helper(&question.kind).to_owned(),
            |copy| copy.helper.to_owned(),
        );
        card = card.child(
            div()
                .id("flow-question-helper")
                .debug_selector(|| "flow-question-helper".into())
                .role(Role::Status)
                .aria_label(helper.clone())
                .test_support()
                .mt(px(8.))
                .text_size(px(theme::font_sub()))
                .line_height(relative(1.43))
                .text_color(theme::text_muted())
                .child(helper),
        );

        let submit_label = match (copy.as_ref(), selected) {
            (Some(copy), Some("yes")) => copy.yes_cta.to_owned(),
            (Some(copy), Some("no")) => copy.no_cta.to_owned(),
            _ => "Answer".to_owned(),
        };
        let question_for_answer = question.clone();
        let needs_side = is_approve && selected.is_none() && !pending;
        let on_submit = cx.listener(
            move |this, _, window: &mut Window, cx: &mut Context<Self>| {
                if answer_enabled {
                    this.answer_from_card(question_for_answer.clone(), window, cx);
                } else if needs_side {
                    this.run_ui.answer_error = Some("Choose a side before answering.".to_owned());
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

        let armed = self.run_ui.abandon_confirm.as_ref() == Some(&run.key);
        let key = run.key.clone();
        let issue = run.dir.clone();
        let abandon = ghost_button(
            "flow-run-card-abandon".to_owned(),
            if armed {
                "Click again to abandon"
            } else {
                "Abandon"
            },
            Some("icons/icon-close.svg"),
            armed,
            cx.listener(move |this, _, _, cx| {
                if this.run_ui.abandon_confirm.as_ref() == Some(&key) {
                    this.abandon_run(issue.clone(), cx);
                } else {
                    this.run_ui.abandon_confirm = Some(key.clone());
                    cx.notify();
                }
            }),
        );

        card = card.child(
            div()
                .mt(px(10.))
                .flex()
                .items_end()
                .gap(px(8.))
                .child(div().flex_1().min_w_0().child(warpui_kit_core::field::text(
                    "flow-answer-field",
                    &self.answer_field,
                    window,
                    cx,
                )))
                .child(answer)
                .child(abandon),
        );
        if let Some(error) = &self.run_ui.answer_error {
            card = card.child(
                div()
                    .id("flow-answer-error")
                    .debug_selector(|| "flow-answer-error".into())
                    .role(Role::Status)
                    .aria_label(error.clone())
                    .test_support()
                    .mt(px(8.))
                    .text_size(px(theme::font_sub()))
                    .text_color(theme::DANGER)
                    .child(error.clone()),
            );
        }
        if pending {
            card = card.child(
                div()
                    .id("flow-answer-pending")
                    .debug_selector(|| "flow-answer-pending".into())
                    .role(Role::Status)
                    .aria_label("Answer sent; waiting for the next scan to close the card.")
                    .test_support()
                    .mt(px(8.))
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
                "This run is paused. Your answer is recorded; Resume continues the run.",
            )
        } else if phase == Some(Phase::Waiting) {
            (
                "flow-answer-footer-waiting",
                "Answering resumes the run at this step's boundary; nothing else moves until then.",
            )
        } else if phase.is_some_and(Phase::is_driving) {
            (
                "flow-answer-footer-driving",
                "Your answer is recorded. The engine continues with it at its next boundary.",
            )
        } else {
            (
                "flow-answer-footer-recorded",
                "Your answer is recorded. Resume continues the run from its record.",
            )
        };
        card.child(
            div()
                .id("flow-answer-footer")
                .debug_selector(move || footer_selector.into())
                .role(Role::Status)
                .aria_label(footer_copy)
                .test_support()
                .mt(px(10.))
                .text_size(px(theme::font_sub()))
                .line_height(relative(1.43))
                .text_color(theme::text_muted())
                .child(footer_copy),
        )
        .into_any_element()
    }

    // ---- answering ----------------------------------------------------------

    /// The answer the card's primary sends: for an approval the chosen literal
    /// `yes`/`no` (plus the optional `: note`), else the old generic contract
    /// of ticked options, typed text or the chosen option.
    fn answer_from_card(
        &mut self,
        question: Question,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let typed = self.answer_field.read(cx).value().trim().to_owned();
        if question.kind == "approve" {
            let Some(side) = approve_side(&question, &self.run_ui.multi).map(str::to_owned) else {
                self.run_ui.answer_error = Some("Choose a side before answering.".to_owned());
                cx.notify();
                return;
            };
            let answer = if typed.is_empty() {
                side
            } else {
                format!("{side}: {typed}")
            };
            self.run_ui.abandon_confirm = None;
            self.submit_answer(question, answer, window, cx);
            return;
        }
        let picked: Vec<String> = self
            .run_ui
            .multi
            .iter()
            .filter(|choice| question.options.iter().any(|option| option == *choice))
            .cloned()
            .collect();
        let answer = if question.kind == "multi" && !picked.is_empty() {
            picked.join(", ")
        } else if !typed.is_empty() {
            typed
        } else {
            picked.first().cloned().unwrap_or_default()
        };
        if answer.trim().is_empty() {
            self.run_ui.answer_error = Some("Pick an option or write an answer.".to_owned());
            cx.notify();
            return;
        }
        self.run_ui.abandon_confirm = None;
        self.submit_answer(question, answer, window, cx);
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
        let (title, provenance, content, open_target) = {
            let Some(brief) = self.run_ui.brief.as_mut() else {
                return div().into_any_element();
            };
            let title = brief.scope.title().to_owned();
            let provenance = format!(
                "Read live from {} · workflow {} · asked by {}",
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
                .px(px(theme::scaled(18.)))
                .py(px(theme::scaled(14.)));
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
            for (index, file) in brief.files.iter_mut().enumerate() {
                let relative = file.relative.clone();
                let source = file.text.clone();
                let editor = ensure_document(&mut file.slot, &run_key, source, window, cx);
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
            (title, provenance, body, target)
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

        let header = div()
            .flex_shrink_0()
            .flex()
            .items_center()
            .gap(px(10.))
            .px(px(theme::scaled(18.)))
            .py(px(theme::scaled(12.)))
            .border_b_1()
            .border_color(theme::hairline())
            .child(
                div()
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
                            .text_size(px(theme::font_heading()))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(theme::text())
                            .child(title.clone()),
                    )
                    .child(
                        div()
                            .id("flow-brief-provenance")
                            .debug_selector(|| "flow-brief-provenance".into())
                            .role(Role::Status)
                            .aria_label(provenance.clone())
                            .test_support()
                            .text_size(px(theme::font_sub()))
                            .text_color(theme::text_muted())
                            .child(provenance),
                    ),
            )
            .child(
                warpui_kit_core::controls::icon_button("flow-brief-x-button", "Close the brief")
                    .debug_selector(|| "flow-brief-x".into())
                    .on_click(close_x_click)
                    .child(icon(
                        "icons/icon-close.svg",
                        px(theme::icon_small()),
                        theme::text_muted(),
                    )),
            );

        let footer = div()
            .flex_shrink_0()
            .flex()
            .items_center()
            .gap(px(8.))
            .px(px(theme::scaled(18.)))
            .py(px(theme::scaled(12.)))
            .border_t_1()
            .border_color(theme::hairline())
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
            ));

        div()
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
            .absolute()
            .inset_0()
            .occlude()
            .bg(theme::SCRIM)
            .flex()
            .items_center()
            .justify_center()
            .p_6()
            .on_click(cx.listener(|this, _, window, cx| {
                cx.stop_propagation();
                this.close_brief(window, cx);
            }))
            .child(
                div()
                    .id("flow-brief-card")
                    .debug_selector(|| "flow-brief-card".into())
                    .track_focus(&self.brief_focus)
                    .occlude()
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .w(px(theme::scaled(820.)))
                    .max_w(relative(1.))
                    .max_h(relative(0.92))
                    .flex()
                    .flex_col()
                    .rounded(px(10.))
                    .border_1()
                    .border_color(theme::line_strong())
                    .bg(theme::popup())
                    .shadow_lg()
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
    on_click: impl Fn(&gpui::ClickEvent, &mut Window, &mut gpui::App) + 'static,
) -> AnyElement {
    let row = div()
        .id(SharedString::from(format!("{selector}-row")))
        .debug_selector(move || selector.clone())
        .flex()
        .items_center()
        .gap(px(8.))
        .w_full()
        .min_h(shell::control_height())
        .px(px(12.))
        .py(px(6.))
        .rounded(px(6.))
        .border_1()
        .border_color(if picked {
            theme::accent()
        } else {
            theme::line_strong()
        })
        .bg(if picked {
            theme::accent_soft()
        } else {
            theme::panel()
        })
        .text_size(px(theme::font_control()))
        .font_weight(FontWeight::MEDIUM)
        .text_color(theme::text())
        .cursor_pointer()
        .hover(move |style| {
            if picked {
                style.bg(theme::accent_soft())
            } else {
                style.bg(theme::raised())
            }
        })
        .on_click(on_click)
        // The empty state is an outline — a circle for one answer, a square for
        // several — so an option reads as a choice and not as a text field. A
        // picked one takes the check in the accent.
        .child(if picked {
            icon(
                "icons/icon-check.svg",
                px(theme::icon_small()),
                theme::accent_ink(),
            )
            .into_any_element()
        } else {
            div()
                .flex_shrink_0()
                .size(px(theme::icon_small()))
                .flex()
                .items_center()
                .justify_center()
                .child(
                    div()
                        .size(px(theme::icon_small() - 4.))
                        .border_1()
                        .border_color(theme::line_strong())
                        .when(multi, |square| square.rounded(px(3.)))
                        .when(!multi, |ring| ring.rounded_full()),
                )
                .into_any_element()
        })
        .child(div().flex_1().min_w_0().child(label.to_owned()));
    let row = if multi {
        row.a11y_toggle(label.to_owned(), picked)
    } else {
        row.a11y_button(label.to_owned())
    };
    row.test_support().into_any_element()
}

/// One radio-choice card of an approval: a leading radio ring or check, the
/// real label and its consequence. The selected card takes the accent edge.
fn radio_card(
    selector: &'static str,
    label: &str,
    consequence: &str,
    picked: bool,
    on_click: impl Fn(&gpui::ClickEvent, &mut Window, &mut gpui::App) + 'static,
) -> AnyElement {
    let consequence_label = consequence.to_owned();
    div()
        .id(SharedString::from(format!("{selector}-card")))
        .debug_selector(move || selector.to_owned())
        .role(Role::RadioButton)
        .aria_label(label.to_owned())
        .aria_description(consequence.to_owned())
        .aria_selected(picked)
        .test_support()
        .flex()
        .items_start()
        .gap(px(10.))
        .w_full()
        .px(px(12.))
        .py(px(9.))
        .rounded(px(6.))
        .border_1()
        .border_color(if picked {
            theme::accent()
        } else {
            theme::line_strong()
        })
        .bg(if picked {
            theme::accent_soft()
        } else {
            theme::panel()
        })
        .cursor_pointer()
        .hover(move |style| {
            if picked {
                style.bg(theme::accent_soft())
            } else {
                style.bg(theme::raised())
            }
        })
        .on_click(on_click)
        .child(if picked {
            icon(
                "icons/icon-check.svg",
                px(theme::icon_small()),
                theme::accent_ink(),
            )
            .into_any_element()
        } else {
            div()
                .flex_shrink_0()
                .size(px(theme::icon_small()))
                .flex()
                .items_center()
                .justify_center()
                .child(
                    div()
                        .size(px(theme::icon_small() - 4.))
                        .border_1()
                        .border_color(theme::line_strong())
                        .rounded_full(),
                )
                .into_any_element()
        })
        .child(
            div()
                .flex_1()
                .min_w_0()
                .flex()
                .flex_col()
                .gap(px(2.))
                .child(
                    div()
                        .text_size(px(theme::font_control()))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(theme::text())
                        .child(label.to_owned()),
                )
                .child(
                    div()
                        .id(SharedString::from(format!("{selector}-consequence")))
                        .debug_selector({
                            let selector = format!("{selector}-consequence");
                            move || selector.clone()
                        })
                        .role(Role::Status)
                        .aria_label(consequence_label)
                        .test_support()
                        .text_size(px(theme::font_sub()))
                        .line_height(relative(1.43))
                        .text_color(theme::text_muted())
                        .child(consequence.to_owned()),
                ),
        )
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
        .line_height(relative(1.43))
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
