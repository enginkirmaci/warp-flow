//! The one read-only AI action on a stopped Flow run.
//!
//! The triggers are the blocked card, the run-error band for `Phase::Failed`,
//! and the run's action menu. The request goes through the shared kit inline
//! runner (`run-prompt` on protocol 4, `general`, `background: true`, no
//! tools); the answer is shown read-only in a band under the run head. No
//! file, run record or session is changed.

use gpui::prelude::*;
use gpui::{ClipboardItem, Context, Entity, SharedString, Window, div, px};
use gpui_kit::TestSupportExt as _;
use std::time::Instant;
use warpui_kit_core::controls::{self, BtnKind};
use warpui_kit_core::tooltip::tooltip_text;
use warpui_kit_core::{icon, motion};
use warpui_kit_markdown::LiveEditorState;
use warpui_kit_platform::ai_action::{
    self, ActionDescriptor, ActionEffect, Availability, CancelToken, ContextRef, InlineAnswer,
    InlineError, InlineRequest,
};

use crate::explain;
use crate::host::RunSnapshot;
use crate::store::{Run, RunKey};
use crate::theme;
use crate::ui::window::FlowApp;

static EXPLAIN_FAILURE: ActionDescriptor = ActionDescriptor {
    id: "flow.explain_failure",
    label: "Explain this failure",
    effect: ActionEffect::ReadOnly,
};

/// The open run's explanation state: the passive Agent check, at most one
/// in-flight request, and the last read-only result or named error.
#[derive(Default)]
pub struct ExplainState {
    availability: Option<Availability>,
    pending: Option<ExplainPending>,
    result: Option<ExplainResult>,
    error: Option<ExplainError>,
}

impl Drop for ExplainState {
    fn drop(&mut self) {
        if let Some(pending) = self.pending.take() {
            log_inline_action(pending.started, "cancelled");
            pending.cancel.cancel();
        }
    }
}

struct ExplainPending {
    request_id: u64,
    key: RunKey,
    issue: std::path::PathBuf,
    cancel: CancelToken,
    started: Instant,
}

struct ExplainResult {
    key: RunKey,
    issue: std::path::PathBuf,
    text: String,
    editor: Entity<LiveEditorState>,
}

struct ExplainError {
    key: RunKey,
    issue: std::path::PathBuf,
    message: String,
}

impl FlowApp {
    /// Refresh the passive install check off the UI thread. It reads the
    /// registry and companion beside the registered Agent; it never starts a
    /// host or opens a socket.
    pub(crate) fn refresh_explain_availability(&mut self, cx: &mut Context<Self>) {
        self.explain_availability_generation = self.explain_availability_generation.wrapping_add(1);
        let generation = self.explain_availability_generation;
        cx.spawn(async move |this, cx| {
            let availability = cx
                .background_executor()
                .spawn(async { ai_action::availability(Ok(())) })
                .await;
            let _ = this.update(cx, |this: &mut FlowApp, cx| {
                this.apply_explain_availability(generation, availability, cx);
            });
        })
        .detach();
    }

    /// Apply a passive check only if it is still the newest one. The
    /// generation lives on the app, not the resettable run state, so a check
    /// started for a previous run can never overwrite the current one.
    fn apply_explain_availability(
        &mut self,
        generation: u32,
        availability: Availability,
        cx: &mut Context<Self>,
    ) {
        if self.explain_availability_generation != generation {
            return;
        }
        if self.run_ui.explain.availability != Some(availability) {
            self.run_ui.explain.availability = Some(availability);
            cx.notify();
        }
    }

    /// The trigger's state: the run is explainable, there is evidence, the
    /// passive Agent check passed, and no other request is in flight.
    pub(crate) fn explain_trigger_state(
        &self,
        run: &Run,
        host: Option<&RunSnapshot>,
    ) -> Result<(), &'static str> {
        explain::explainable(run, host)?;
        if self.run_ui.explain.pending.is_some() {
            return Err("Agent is already explaining this run");
        }
        match &self.run_ui.explain.availability {
            Some(Availability::Ready) => Ok(()),
            Some(Availability::Unavailable(reason)) => Err(reason),
            None => Err("Checking Warp Agent…"),
        }
    }

    /// The blocked card's button. It is always present on that card; a
    /// disabled state carries its reason in the tooltip.
    pub(crate) fn render_explain_blocked_button(
        &self,
        run: &Run,
        host: Option<&RunSnapshot>,
        cx: &mut Context<Self>,
    ) -> gpui::AnyElement {
        let state = self.explain_trigger_state(run, host);
        let enabled = state.is_ok();
        let reason = state.err().unwrap_or("");
        let pending = self.run_ui.explain.pending.is_some();
        let label = if pending {
            "Explaining…"
        } else {
            "Explain with Agent"
        };
        let key = run.key.clone();
        let button = controls::button(
            "flow-run-explain-btn",
            label,
            BtnKind::Chip,
            theme::accent(),
            theme::font_control(),
            enabled,
            cx.listener(move |this, _, window, cx| {
                if !enabled {
                    return;
                }
                this.start_explain(&key, window, cx);
            }),
        );
        let mut wrapper = div()
            .id("flow-run-explain-slot")
            .debug_selector(|| "flow-run-explain".into())
            .mt(px(theme::scaled(10.)))
            .child(button);
        if let Some(reason) = (!enabled)
            .then_some(reason)
            .filter(|reason| !reason.is_empty())
        {
            wrapper = wrapper.tooltip(tooltip_text(reason.to_owned()));
        }
        wrapper.into_any_element()
    }

    /// The run menu's explanation row. Closed, driving and waiting runs do not
    /// get a dead row; an eligible run with no evidence or no Agent gets a
    /// dimmed row with its reason.
    pub(crate) fn render_explain_menu_row(
        &self,
        run: &Run,
        host: Option<&RunSnapshot>,
        cx: &mut Context<Self>,
    ) -> Option<gpui::AnyElement> {
        explain::state_eligible(run, host).ok()?;
        let state = self.explain_trigger_state(run, host);
        let enabled = state.is_ok();
        let reason = state.err().unwrap_or("");
        let pending = self.run_ui.explain.pending.is_some();
        let label = if pending {
            "Explaining…"
        } else {
            "Explain this failure"
        };
        let key = run.key.clone();
        let row = if enabled {
            controls::menu_row_with_icon(
                "flow-run-explain-menu-row",
                label,
                "icons/icon-send.svg",
                theme::text_dim(),
                None,
                false,
                theme::font_control(),
                cx.listener(move |this, _, window, cx| {
                    this.close_run_menu(cx);
                    this.start_explain(&key, window, cx);
                }),
            )
        } else {
            // The kit helper hardcodes `enabled = true` (pointer, hover and no
            // disabled announcement). A disabled explanation row is a local
            // read-only row with the same look but no pointer, hover or click,
            // and its accessibility label/description state why it is off.
            disabled_explain_menu_row(label, reason)
        };
        let mut wrapper = div()
            .id("flow-run-explain-menu-slot")
            .debug_selector(|| "flow-run-explain-menu".into())
            .child(row);
        if enabled {
            wrapper = wrapper.cursor_pointer();
        } else {
            wrapper = wrapper.opacity(0.55);
            if !reason.is_empty() {
                wrapper = wrapper.tooltip(tooltip_text(reason.to_owned()));
            }
        }
        Some(wrapper.into_any_element())
    }

    /// Start an explicit explanation of `key`'s failure. The caller has
    /// already checked the trigger state; it is checked again here and the
    /// prompt is built from the current snapshot, never from render state.
    pub(crate) fn start_explain(
        &mut self,
        key: &RunKey,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(run) = self.snapshot.find(key).cloned() else {
            return;
        };
        let host = self.host_snapshot.run(&run.dir).cloned();
        if self.explain_trigger_state(&run, host.as_ref()).is_err() {
            return;
        }
        let Some(prompt) = explain::prompt(&run, host.as_ref()) else {
            return;
        };
        self.next_explain_request = self.next_explain_request.wrapping_add(1);
        let request_id = self.next_explain_request;
        let cancel = CancelToken::new();
        self.run_ui.explain.pending = Some(ExplainPending {
            request_id,
            key: run.key.clone(),
            issue: run.dir.clone(),
            cancel: cancel.clone(),
            started: Instant::now(),
        });
        self.run_ui.explain.result = None;
        self.run_ui.explain.error = None;
        cx.notify();

        let request = InlineRequest {
            action: &EXPLAIN_FAILURE,
            context: ContextRef::FlowRun {
                issue: run.dir.clone(),
            },
            body: prompt,
            idempotency: None,
            timeout: None,
        };
        cx.spawn_in(window, async move |this, cx| {
            let result = cx
                .background_executor()
                .spawn(async move { ai_action::run(request, |_| {}, &cancel) })
                .await;
            let _ = this.update_in(cx, |this, window, cx| {
                this.finish_explain(request_id, result, window, cx);
            });
        })
        .detach();
    }

    /// Cancel the in-flight explanation and drop its result/error panel.
    pub(crate) fn cancel_explain(&mut self, cx: &mut Context<Self>) {
        if let Some(pending) = self.run_ui.explain.pending.take() {
            log_inline_action(pending.started, "cancelled");
            pending.cancel.cancel();
        }
        self.run_ui.explain.result = None;
        self.run_ui.explain.error = None;
        cx.notify();
    }

    pub(crate) fn dismiss_explain_result(&mut self, cx: &mut Context<Self>) {
        self.run_ui.explain.result = None;
        cx.notify();
    }

    pub(crate) fn dismiss_explain_error(&mut self, cx: &mut Context<Self>) {
        self.run_ui.explain.error = None;
        cx.notify();
    }

    fn finish_explain(
        &mut self,
        request_id: u64,
        result: Result<InlineAnswer, InlineError>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let pending = match self.run_ui.explain.pending.take() {
            Some(pending) if pending.request_id == request_id => pending,
            Some(pending) => {
                self.run_ui.explain.pending = Some(pending);
                return;
            }
            None => return,
        };
        let outcome = match &result {
            Ok(_) => "completed",
            Err(InlineError::Cancelled) => "cancelled",
            Err(_) => "error",
        };
        log_inline_action(pending.started, outcome);
        if self.run_ui.issue.as_deref() != Some(pending.issue.as_path()) {
            return;
        }
        match result {
            Ok(answer) => {
                let editor = warpui_kit_markdown::read_only_document(
                    SharedString::from(answer.text.clone()),
                    window,
                    cx,
                );
                self.run_ui.explain.result = Some(ExplainResult {
                    key: pending.key,
                    issue: pending.issue,
                    text: answer.text,
                    editor,
                });
                self.run_ui.explain.error = None;
                cx.notify();
            }
            Err(InlineError::Cancelled) => {
                cx.notify();
            }
            Err(error) => {
                self.run_ui.explain.error = Some(ExplainError {
                    key: pending.key,
                    issue: pending.issue,
                    message: error.user_message(),
                });
                self.run_ui.explain.result = None;
                cx.notify();
            }
        }
    }

    /// The read-only band for the current run: busy with Cancel, the result
    /// with Copy/Dismiss, or a named error with Dismiss.
    pub(crate) fn render_explain_band(
        &self,
        run: &Run,
        cx: &mut Context<Self>,
    ) -> Option<gpui::AnyElement> {
        let state = &self.run_ui.explain;
        if let Some(pending) = state.pending.as_ref()
            && pending.issue == run.dir
            && pending.key == run.key
        {
            let mut band = explain_band("flow-explain-busy");
            band = band.child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(theme::scaled(8.)))
                    .child(
                        div()
                            .id("flow-explain-spinner-slot")
                            .debug_selector(|| "flow-explain-spinner".into())
                            .child(motion::spinner(
                                "flow-explain-spinner",
                                "icons/icon-spinner.svg",
                                px(theme::scaled(14.)),
                                theme::text_muted(),
                            )),
                    )
                    .child(
                        div()
                            .text_size(px(theme::font_sub()))
                            .text_color(theme::text_muted())
                            .child("Agent is explaining this failure…"),
                    )
                    .child(div().flex_1())
                    .child(explain_button(
                        "flow-explain-cancel",
                        controls::button(
                            "flow-explain-cancel-btn",
                            "Cancel",
                            BtnKind::Chip,
                            theme::accent(),
                            theme::font_control(),
                            true,
                            cx.listener(|this, _, _, cx| this.cancel_explain(cx)),
                        ),
                    )),
            );
            return Some(band.into_any_element());
        }
        if let Some(result) = state.result.as_ref()
            && result.issue == run.dir
            && result.key == run.key
        {
            let text = result.text.clone();
            let editor = result.editor.clone();
            let mut band = explain_band("flow-explain-result");
            band = band
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(theme::scaled(8.)))
                        .child(
                            div()
                                .text_size(px(theme::font_body()))
                                .font_weight(gpui::FontWeight::SEMIBOLD)
                                .text_color(theme::text())
                                .child("Explanation"),
                        )
                        .child(
                            div()
                                .text_size(px(theme::font_meta()))
                                .text_color(theme::text_muted())
                                .child("Read-only · Agent"),
                        )
                        .child(div().flex_1())
                        .child(explain_button(
                            "flow-explain-copy",
                            controls::button(
                                "flow-explain-copy-btn",
                                "Copy",
                                BtnKind::Chip,
                                theme::accent(),
                                theme::font_control(),
                                true,
                                cx.listener(move |_, _, _, cx| {
                                    cx.write_to_clipboard(ClipboardItem::new_string(text.clone()));
                                }),
                            ),
                        ))
                        .child(explain_button(
                            "flow-explain-dismiss",
                            controls::button(
                                "flow-explain-dismiss-btn",
                                "Dismiss",
                                BtnKind::Chip,
                                theme::accent(),
                                theme::font_control(),
                                true,
                                cx.listener(|this, _, _, cx| this.dismiss_explain_result(cx)),
                            ),
                        )),
                )
                .child(
                    div()
                        .id("flow-explain-preview")
                        .debug_selector(|| "flow-explain-preview".into())
                        .mt(px(theme::scaled(6.)))
                        .max_h(px(theme::scaled(360.)))
                        .overflow_y_scroll()
                        .child(warpui_kit_markdown::render_read_only_document_in_card(
                            &editor, cx,
                        )),
                );
            return Some(band.into_any_element());
        }
        if let Some(error) = state.error.as_ref()
            && error.issue == run.dir
            && error.key == run.key
        {
            let message = error.message.clone();
            let mut band = explain_band("flow-explain-error");
            band = band.child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(theme::scaled(8.)))
                    .child(
                        div()
                            .text_size(px(theme::font_sub()))
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .text_color(theme::DANGER)
                            .child("Could not explain this failure"),
                    )
                    .child(
                        div()
                            .id("flow-explain-error-message")
                            .role(gpui::Role::Status)
                            .aria_label(message.clone())
                            .test_support()
                            .flex_1()
                            .min_w_0()
                            .text_size(px(theme::font_sub()))
                            .text_color(theme::text_muted())
                            .child(message),
                    )
                    .child(explain_button(
                        "flow-explain-error-dismiss",
                        controls::button(
                            "flow-explain-error-dismiss-btn",
                            "Dismiss",
                            BtnKind::Chip,
                            theme::accent(),
                            theme::font_control(),
                            true,
                            cx.listener(|this, _, _, cx| this.dismiss_explain_error(cx)),
                        ),
                    )),
            );
            return Some(band.into_any_element());
        }
        None
    }

    // ---- probe surface ---------------------------------------------------

    #[doc(hidden)]
    pub fn explain_in_flight_for_probe(&self) -> bool {
        self.run_ui.explain.pending.is_some()
    }

    #[doc(hidden)]
    pub fn explain_result_for_probe(&self) -> Option<String> {
        self.run_ui
            .explain
            .result
            .as_ref()
            .map(|result| result.text.clone())
    }

    #[doc(hidden)]
    pub fn explain_error_for_probe(&self) -> Option<String> {
        self.run_ui
            .explain
            .error
            .as_ref()
            .map(|error| error.message.clone())
    }

    #[doc(hidden)]
    pub fn explain_availability_for_probe(&self) -> Option<Availability> {
        self.run_ui.explain.availability
    }

    #[doc(hidden)]
    pub fn explain_availability_generation_for_probe(&self) -> u32 {
        self.explain_availability_generation
    }

    #[doc(hidden)]
    pub fn apply_explain_availability_for_probe(
        &mut self,
        generation: u32,
        availability: Availability,
        cx: &mut Context<Self>,
    ) {
        self.apply_explain_availability(generation, availability, cx);
    }

    #[doc(hidden)]
    pub fn explain_cancel_token_for_probe(&self) -> Option<CancelToken> {
        self.run_ui
            .explain
            .pending
            .as_ref()
            .map(|pending| pending.cancel.clone())
    }

    #[doc(hidden)]
    pub fn explain_pending_request_for_probe(&self) -> Option<u64> {
        self.run_ui
            .explain
            .pending
            .as_ref()
            .map(|pending| pending.request_id)
    }

    #[doc(hidden)]
    pub fn set_explain_availability_for_probe(&mut self, availability: Availability) {
        self.run_ui.explain.availability = Some(availability);
    }

    #[doc(hidden)]
    pub fn start_explain_for_probe(&mut self, key: &RunKey) -> bool {
        let Some(run) = self.snapshot.find(key).cloned() else {
            return false;
        };
        let host = self.host_snapshot.run(&run.dir).cloned();
        if self.explain_trigger_state(&run, host.as_ref()).is_err() {
            return false;
        }
        let Some(prompt) = explain::prompt(&run, host.as_ref()) else {
            return false;
        };
        self.next_explain_request = self.next_explain_request.wrapping_add(1);
        let request_id = self.next_explain_request;
        self.run_ui.explain.pending = Some(ExplainPending {
            request_id,
            key: run.key.clone(),
            issue: run.dir.clone(),
            cancel: CancelToken::new(),
            started: Instant::now(),
        });
        self.run_ui.explain.result = None;
        self.run_ui.explain.error = None;
        let _ = prompt;
        true
    }

    #[doc(hidden)]
    pub fn complete_explain_for_probe(
        &mut self,
        text: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(pending) = self.run_ui.explain.pending.take() else {
            return;
        };
        let request_id = pending.request_id;
        let issue = pending.issue.clone();
        self.run_ui.explain.pending = Some(pending);
        self.finish_explain(
            request_id,
            Ok(InlineAnswer {
                context: ContextRef::FlowRun { issue },
                run: "probe-run".to_owned(),
                text: text.to_owned(),
            }),
            window,
            cx,
        );
    }

    /// Deliver a completion for a specific request id. Used to prove a late
    /// result from an earlier run cannot complete the current run's request.
    #[doc(hidden)]
    pub fn deliver_explain_for_probe(
        &mut self,
        request_id: u64,
        text: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(issue) = self
            .run_ui
            .explain
            .pending
            .as_ref()
            .map(|pending| pending.issue.clone())
        else {
            return;
        };
        self.finish_explain(
            request_id,
            Ok(InlineAnswer {
                context: ContextRef::FlowRun { issue },
                run: "probe-run".to_owned(),
                text: text.to_owned(),
            }),
            window,
            cx,
        );
    }
}

fn explain_band(selector: &'static str) -> gpui::Stateful<gpui::Div> {
    div()
        .id(selector)
        .debug_selector(move || selector.into())
        .w_full()
        .px(px(theme::scaled(20.)))
        .py(px(theme::scaled(10.)))
        .bg(theme::surface())
        .border_b_1()
        .border_color(theme::hairline())
        .flex()
        .flex_col()
}

fn explain_button(selector: &'static str, button: gpui::AnyElement) -> gpui::AnyElement {
    div()
        .id(selector)
        .debug_selector(move || selector.into())
        .child(button)
        .into_any_element()
}

fn log_inline_action(started: Instant, outcome: &'static str) {
    tracing::info!(
        action = "flow.explain_failure",
        outcome,
        duration_ms = started.elapsed().as_millis() as u64,
        "inline AI action"
    );
}

fn disabled_explain_menu_row(label: &str, reason: &str) -> gpui::AnyElement {
    let aria_label = if reason.is_empty() {
        format!("{label} (unavailable)")
    } else {
        format!("{label} (unavailable: {reason})")
    };
    let mut row = div()
        .id("flow-run-explain-menu-row")
        .debug_selector(|| "flow-run-explain-menu-row".into())
        .role(gpui::Role::MenuItem)
        .aria_label(aria_label)
        .test_support()
        .px_3()
        .py_1p5()
        .rounded_md()
        .flex()
        .items_center()
        .justify_between()
        .gap_3()
        .text_size(px(theme::font_control()))
        .text_color(theme::text_dim())
        .on_mouse_down(gpui::MouseButton::Left, |_, _, cx| cx.stop_propagation())
        .child(
            div()
                .flex_shrink_0()
                .flex()
                .items_center()
                .justify_center()
                .w(px(16.))
                .h(px(16.))
                .child(icon(
                    "icons/icon-send.svg",
                    px(theme::icon_small()),
                    theme::text_dim(),
                )),
        )
        .child(div().min_w_0().flex_1().truncate().child(label.to_owned()));
    if !reason.is_empty() {
        row = row.aria_description(reason.to_owned());
    }
    row.into_any_element()
}
