//! The workflow form: the editable rows in the inspector and the catalog
//! selects they open.
//!
//! A row draws one part of the selected step's shape and its controls write
//! back through the screen's `edit_step` and `refill_fields`, so the graph,
//! the fields and the dirty flag stay the screen's own. The frame that places
//! these rows is in `render`.

use std::rc::Rc;

use gpui::prelude::*;
use gpui::{AnyElement, App, Context, Entity, FontWeight, SharedString, Window, div, px};
use gpui_kit::component::input::InputState;
use warp_flow_core::graph::{
    DEFAULT_QUESTION_ASK, Edge, MAX_QUESTION_OPTIONS, OnExhausted, QUESTION_ASKS, QuestionAsk,
    Step, StepKind, Trigger,
};
use warp_flow_core::isolation::{OutsideReason, propose_policy, sync_policy_to_flow};
use warp_flow_core::repo_map::RepoMapMode;
use warpui_kit_core::field;
use warpui_kit_core::settings as kit;
use warpui_kit_core::{A11y as _, tooltip::tooltip_text};

use crate::store;
use crate::theme;
use crate::ui::select::{self, Choice, Select};

use super::helpers::{
    action_link, label_row, mode_chip, quiet_word, settle_catalog_fields, step_chip, with_current,
};
use super::{
    CATALOG_FIELDS, CatalogField, FIELD_ROW_HEIGHT, LABEL_WIDTH, NO_CATALOG, WorkflowScreen,
};

impl WorkflowScreen {
    /// The Kind row: the family's segmented control.
    ///
    /// A stacked row, not a label-left one: five kinds need more width than the
    /// label column leaves a 1500 px window's inspector, and a clipped last
    /// option is a choice a person cannot make. `settings::stack_row` is the
    /// family's shape for exactly this.
    pub(super) fn kind_row(&self, step: &Step, cx: &mut Context<Self>) -> AnyElement {
        let kinds = vec![
            kit::Choice::new("harness", "harness", step.kind == StepKind::Harness),
            kit::Choice::new("gate", "gate", step.kind == StepKind::Gate),
            kit::Choice::new("question", "question", step.kind == StepKind::Question),
            kit::Choice::new("merge", "merge", step.kind == StepKind::Merge),
            kit::Choice::new("summary", "summary", step.kind == StepKind::Summary),
            kit::Choice::new("cleanup", "cleanup", step.kind == StepKind::Cleanup),
        ];
        let segmented = div()
            .flex()
            .flex_wrap()
            .items_center()
            // The five kinds are the widest set in the family: at the meta
            // step the trough is wider than the form and clips its last
            // segment, so this one control reads at the micro step.
            .child(kit::segmented_sized(
                "flow-step-kind",
                kinds,
                theme::font_micro(),
                {
                    // `segmented` hands the key back to a plain app closure, so the
                    // screen is reached through its entity
                    let sheet = cx.entity();
                    move |key: SharedString, window, cx| {
                        let key = key.to_string();
                        sheet.update(cx, |this, cx| {
                            this.set_kind(&key, cx);
                            // a merge step's fixed shape drops the rework edge, so
                            // the budget field has to forget the value it held
                            this.refill_fields(window, cx);
                            cx.notify();
                        });
                    }
                },
            ));
        kit::stack_row("flow-step-kind-row", "Kind", segmented, true)
    }

    /// The Ask row: which shape of question a question step asks (ADR-0034).
    pub(super) fn ask_row(
        &self,
        step: &Step,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let current = step.ask.as_deref().unwrap_or(DEFAULT_QUESTION_ASK);
        let choices: Vec<kit::Choice> = QUESTION_ASKS
            .iter()
            .map(|word| kit::Choice::new(*word, *word, current == *word))
            .collect();
        let segmented = div()
            .flex()
            .flex_wrap()
            .items_center()
            .child(kit::segmented_sized(
                "flow-step-ask",
                choices,
                theme::font_micro(),
                {
                    let sheet = cx.entity();
                    move |key: SharedString, window, cx| {
                        let key = key.to_string();
                        sheet.update(cx, |this, cx| {
                            this.set_ask(&key, cx);
                            this.refill_fields(window, cx);
                            cx.notify();
                        });
                    }
                },
            ));
        kit::stack_row("flow-step-ask-row", "Ask", segmented, true)
    }

    /// The option rows of a `select`/`multi` question, with add and remove
    /// controls. An `approve`/`text` question that still carries options shows
    /// them too, so the invalid file can be fixed by removing them.
    pub(super) fn options_section(
        &self,
        step: &Step,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let Some(fields) = self.fields.as_ref() else {
            return div().into_any_element();
        };
        let typed_choice = step.question_ask().is_some_and(QuestionAsk::takes_options);
        if !typed_choice && step.options.is_none() {
            return div().into_any_element();
        }
        let mut body = div()
            .debug_selector(|| "flow-step-options-body".into())
            .flex()
            .flex_col()
            .gap(px(6.))
            .flex_1()
            .min_w_0();
        let hint = match step.question_ask() {
            Some(QuestionAsk::Select) => {
                "The person picks exactly one option. Options are trimmed, unique and may not contain commas."
            }
            Some(QuestionAsk::Multi) => {
                "The person picks one or more options; the answer is comma-separated in option order. Options are trimmed, unique and may not contain commas."
            }
            _ => "Options are only offered by a select or multi question.",
        };
        body = body.child(
            div()
                .text_size(px(theme::font_micro()))
                .text_color(theme::text_muted())
                .whitespace_normal()
                .child(hint),
        );
        if fields.options.is_empty() {
            body = body.child(quiet_word("No options yet. Add at least one."));
        }
        for (index, input) in fields.options.iter().enumerate() {
            body = body.child(
                div()
                    .id(SharedString::from(format!("flow-step-option-row-{index}")))
                    .debug_selector({
                        let selector = format!("flow-step-option-row-{index}");
                        move || selector.clone()
                    })
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .min_h(px(theme::scaled(38.)))
                    .child(
                        div()
                            .flex_shrink_0()
                            .w(px(theme::scaled(22.)))
                            .text_size(px(theme::font_micro()))
                            .text_color(theme::text_muted())
                            .child(format!("{}", index + 1)),
                    )
                    .child(div().flex_1().min_w_0().child(field::mono(
                        format!("flow-field-option-{index}"),
                        input,
                        window,
                        cx,
                    )))
                    .child(step_chip(
                        format!("flow-step-option-remove-{index}"),
                        "\u{00d7}".to_owned(),
                        format!("Remove option {}", index + 1),
                        false,
                        cx.listener(move |this, _, _, cx| {
                            this.remove_option(index, cx);
                        }),
                    )),
            );
        }
        let at_limit = fields.options.len() >= MAX_QUESTION_OPTIONS;
        if typed_choice {
            if at_limit {
                body = body.child(
                    div()
                        .text_size(px(theme::font_micro()))
                        .text_color(theme::text_muted())
                        .child(format!("At the limit of {MAX_QUESTION_OPTIONS} options.")),
                );
            } else {
                body = body.child(action_link(
                    "flow-step-option-add",
                    "Add option",
                    Some("Add an answer option to this question."),
                    cx.listener(|this, _, _, cx| this.add_option(cx)),
                ));
            }
        }
        label_row("flow-step-options", "Options", true)
            .debug_selector(|| "flow-step-options".into())
            .child(body)
            .into_any_element()
    }

    /// Set the selected question step's shape, clearing options the new shape
    /// does not accept.
    fn set_ask(&mut self, key: &str, cx: &mut Context<Self>) {
        let Some(ask) = QuestionAsk::parse(key) else {
            return;
        };
        self.edit_step(cx, |step| {
            step.ask = (ask != QuestionAsk::Approve).then(|| ask.as_str().to_owned());
            if !ask.takes_options() {
                step.options = None;
            }
        });
        self.fields = None;
        self.graph_fields = None;
        cx.notify();
    }

    /// Add one empty option row to the selected question step.
    fn add_option(&mut self, cx: &mut Context<Self>) {
        let count = self
            .step()
            .and_then(|step| step.options.as_ref())
            .map_or(0, Vec::len);
        if count >= MAX_QUESTION_OPTIONS {
            self.error = Some(format!(
                "A question may offer at most {MAX_QUESTION_OPTIONS} options."
            ));
            cx.notify();
            return;
        }
        self.edit_step(cx, |step| {
            step.options
                .get_or_insert_with(Vec::new)
                .push(String::new());
        });
        self.fields = None;
        cx.notify();
    }

    /// Remove option `index` from the selected question step.
    fn remove_option(&mut self, index: usize, cx: &mut Context<Self>) {
        self.edit_step(cx, |step| {
            if let Some(options) = step.options.as_mut()
                && index < options.len()
            {
                options.remove(index);
                if options.is_empty() {
                    step.options = None;
                }
            }
        });
        self.fields = None;
        cx.notify();
    }

    /// One editable row: the label at 112, the 36-high mono field beside it.
    pub(super) fn field_row(
        &self,
        label: &str,
        key: &str,
        input: Option<Entity<InputState>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let mut row = div()
            .flex()
            .items_center()
            .gap(px(12.))
            .min_h(px(theme::scaled(FIELD_ROW_HEIGHT)))
            .py(px(6.))
            .child(
                div()
                    .flex_shrink_0()
                    .w(px(theme::scaled(LABEL_WIDTH)))
                    .text_size(px(theme::font_label()))
                    .text_color(theme::text_dim())
                    .child(label.to_owned()),
            );
        match input {
            Some(input) => {
                row = row.child(div().flex_1().min_w_0().child(field::mono(
                    format!("flow-field-{key}"),
                    &input,
                    window,
                    cx,
                )));
            }
            None => {
                row = row.child(quiet_word("Select a step first."));
            }
        }
        row.into_any_element()
    }

    /// A merge step's mode: `local` lands the branch itself, `pr` opens a pull
    /// request and waits for a person to merge it (ADR-0035).
    pub(super) fn merge_mode_row(&self, step: &Step, cx: &mut Context<Self>) -> AnyElement {
        let current = step.merge_mode();
        let row =
            label_row("flow-step-mode", "Mode", true).debug_selector(|| "flow-step-mode".into());
        let mut chips = div().flex().items_center().gap(px(6.));
        for (value, label, hint) in [
            ("local", "Local", "Merge the task branch into main locally"),
            (
                "pr",
                "Pull request",
                "Push the branch, open a PR and wait for a person to merge it",
            ),
        ] {
            let selected = current == value;
            chips = chips.child(mode_chip(
                format!("flow-step-mode-{value}"),
                label.to_owned(),
                hint.to_owned(),
                selected,
                cx.listener(move |this, _, _, cx| {
                    let value = value.to_owned();
                    this.edit_step(cx, |step| step.mode = Some(value));
                    cx.notify();
                }),
            ));
        }
        row.child(chips).into_any_element()
    }

    /// Whether a merge step pushes its own landing (local mode). PR mode
    /// pushes the task branch itself, so validation refuses `push = true`
    /// beside `mode = "pr"` (ADR-0035).
    pub(super) fn merge_push_row(&self, step: &Step, cx: &mut Context<Self>) -> AnyElement {
        kit::switch_row(
            "flow-step-push",
            "Push",
            "flow-step-push",
            step.push,
            false,
            {
                let sheet = cx.entity();
                move |checked: &bool, _window, cx| {
                    let checked = *checked;
                    sheet.update(cx, |this, cx| {
                        this.edit_step(cx, |step| step.push = checked);
                        cx.notify();
                    });
                }
            },
        )
        .into_any_element()
    }

    /// One catalog field as the select draws it: the step's value, the list of
    /// what the door publishes for it, and the line the list leads with.
    ///
    /// The three cascade. `harness` lists every harness the door publishes;
    /// `agent` lists the selectable agents of the harness the step names;
    /// `model` lists the models of the harness the step names, or every model
    /// when it names none (picking one then names its harness too); `effort`
    /// lists the variants of the model the step names, and a field that waits
    /// on another says so rather than showing an empty list.
    fn select_of(&self, field: CatalogField) -> Option<Select<'_>> {
        let step = self.step()?;
        let (value, choices, note) = match field {
            CatalogField::Harness => (
                step.harness.clone(),
                self.catalog
                    .iter()
                    .map(|harness| Choice::new(&harness.id).with_hint(Some(harness.label.clone())))
                    .collect(),
                (self.catalog.is_empty()).then(|| NO_CATALOG.to_owned()),
            ),
            CatalogField::Agent => {
                let mut choices = Vec::new();
                let note = if self.catalog.is_empty() {
                    Some(NO_CATALOG.to_owned())
                } else {
                    match step.harness.as_deref() {
                        None => {
                            Some("An agent belongs to a harness: pick a harness first.".to_owned())
                        }
                        Some(id) => match self.catalog.iter().find(|harness| harness.id == id) {
                            None => Some(format!(
                                "The door publishes no harness `{id}`, so its agents are \
                                 unknown. Pick a harness first."
                            )),
                            Some(harness) => {
                                choices = harness
                                    .agents
                                    .iter()
                                    .filter(|agent| agent.selectable())
                                    .map(|agent| {
                                        Choice::new(&agent.name).with_hint(Some(agent.mode.clone()))
                                    })
                                    .collect();
                                choices.is_empty().then(|| {
                                    format!(
                                        "`{id}` publishes no selectable agents; leave the agent \
                                         empty to let the harness choose."
                                    )
                                })
                            }
                        },
                    }
                };
                (step.agent.clone(), choices, note)
            }
            CatalogField::Model => {
                let mut choices = Vec::new();
                let mut published = false;
                for harness in &self.catalog {
                    if step
                        .harness
                        .as_deref()
                        .is_some_and(|wanted| wanted != harness.id)
                    {
                        continue;
                    }
                    published = true;
                    for model in &harness.models {
                        // with no harness named, the row says which harness it
                        // belongs to: picking it names that harness
                        let hint = step.harness.is_none().then(|| harness.id.clone());
                        choices.push(Choice::new(&model.key).with_hint(hint));
                    }
                }
                let note = match &step.harness {
                    None if self.catalog.is_empty() => Some(NO_CATALOG.to_owned()),
                    Some(id) if !published && !self.catalog.is_empty() => Some(format!(
                        "The door publishes no harness `{id}`, so it publishes no models for \
                         this step. Pick a harness first."
                    )),
                    _ => None,
                };
                (step.model.clone(), choices, note)
            }
            CatalogField::Effort => {
                let model = step.model.as_deref();
                let variants = model.and_then(|model| self.model_entry(step, model));
                let choices = variants
                    .map(|model| {
                        model
                            .variants
                            .iter()
                            .map(|effort| Choice::new(effort))
                            .collect()
                    })
                    .unwrap_or_default();
                let note = match (model, &variants) {
                    (None, _) => {
                        Some("An effort is a variant of a model: pick a model first.".to_owned())
                    }
                    (Some(model), Some(entry)) if entry.variants.is_empty() => Some(format!(
                        "`{model}` publishes no efforts, so it runs with its own default."
                    )),
                    (Some(model), None) => Some(format!(
                        "`{model}` is not in the door's catalog, so its efforts are unknown."
                    )),
                    _ => None,
                };
                (step.effort.clone(), choices, note)
            }
        };
        Some(Select {
            id: field.id(),
            label: field.label(),
            value: value.clone(),
            unset: field.unset(),
            choices: with_current(choices, value.as_deref()),
            note,
            open: self.open_select == Some(field),
        })
    }

    /// The catalog's entry for `model`, as the step's harness publishes it, or
    /// the first harness that publishes it when the step names none.
    fn model_entry<'a>(&'a self, step: &Step, model: &str) -> Option<&'a store::CatalogModelEntry> {
        let harness = match step.harness.as_deref() {
            Some(id) => self.catalog.iter().find(|harness| harness.id == id),
            None => self
                .catalog
                .iter()
                .find(|harness| harness.models.iter().any(|entry| entry.key == model)),
        }?;
        harness.models.iter().find(|entry| entry.key == model)
    }

    /// One catalog field of the form: its trigger, and the click that opens it.
    pub(super) fn catalog_row(
        &self,
        field: CatalogField,
        _step: &Step,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let Some(select) = self.select_of(field) else {
            return div().into_any_element();
        };
        let index = CATALOG_FIELDS
            .iter()
            .position(|other| *other == field)
            .unwrap_or_default();
        let focus = self
            .select_focus
            .get(index)
            .cloned()
            .unwrap_or_else(|| cx.focus_handle());
        let sheet = cx.entity();
        let toggle_sheet = sheet.clone();
        let dismiss_sheet = sheet.clone();
        select::row(
            &select,
            theme::scaled(LABEL_WIDTH),
            &self.select_anchors,
            &focus,
            move |_: &gpui::ClickEvent, window, cx| {
                toggle_sheet.update(cx, |this, cx| this.toggle_select(field, window, cx));
            },
            move |cx| {
                dismiss_sheet.update(cx, |this, cx| this.close_select(cx));
            },
            window,
        )
    }

    /// The open list, rendered by the inspector rather than by the row: the
    /// form scrolls, and a list that is a child of it would be clipped by the
    /// scroller and could not open past the pane's edge.
    pub(super) fn select_panel(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        let field = self.open_select?;
        let select = self.select_of(field)?;
        let sheet = cx.entity();
        let pick_sheet = sheet.clone();
        let dismiss_sheet = sheet.clone();
        let pick: select::PickFn =
            Rc::new(move |value: &str, window: &mut Window, cx: &mut App| {
                let value = value.to_owned();
                pick_sheet.update(cx, |this, cx| {
                    this.pick_select(field, &value, window, cx);
                });
            });
        let dismiss: select::DismissFn = Rc::new(move |cx: &mut App| {
            dismiss_sheet.update(cx, |this, cx| this.close_select(cx));
        });
        select::panel(&select, &self.select_anchors, pick, dismiss)
    }

    /// Open `field`'s list, or close it when it is the one showing. The
    /// trigger takes focus, so Escape closes the list from the keyboard too.
    fn toggle_select(&mut self, field: CatalogField, window: &mut Window, cx: &mut Context<Self>) {
        self.open_select = (self.open_select != Some(field)).then_some(field);
        if self.open_select.is_some()
            && let Some(index) = CATALOG_FIELDS.iter().position(|other| *other == field)
            && let Some(focus) = self.select_focus.get(index)
        {
            window.focus(focus, cx);
        }
        cx.notify();
    }

    /// Close whichever list is open.
    fn close_select(&mut self, cx: &mut Context<Self>) {
        if self.open_select.take().is_some() {
            cx.notify();
        }
    }

    /// Write a pick: the value, or `None` for the row that clears the field.
    ///
    /// A pick can invalidate what it no longer explains, so the step is settled
    /// afterwards: a harness that does not publish the step's model drops the
    /// model and its effort, and a model that does not offer the effort drops
    /// the effort. Picking a model while the step names no harness names the
    /// harness that publishes it, so what the run uses is what the form shows.
    fn pick_select(
        &mut self,
        field: CatalogField,
        value: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let value = (!value.is_empty()).then(|| value.to_owned());
        let catalog = self.catalog.clone();
        self.edit_step(cx, |step| {
            match field {
                CatalogField::Harness => step.harness = value,
                CatalogField::Agent => step.agent = value,
                CatalogField::Model => {
                    if step.harness.is_none()
                        && let Some(model) = value.as_deref()
                    {
                        step.harness = catalog
                            .iter()
                            .find(|harness| harness.models.iter().any(|entry| entry.key == model))
                            .map(|harness| harness.id.clone());
                    }
                    step.model = value;
                }
                CatalogField::Effort => step.effort = value,
            }
            settle_catalog_fields(step, &catalog);
        });
        self.open_select = None;
        self.refill_fields(window, cx);
        cx.notify();
    }

    /// The flow's agent isolation: the committed policy and this machine's
    /// install state, or the auto-proposal for a flow that has none yet.
    pub(super) fn isolation_section(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        if self.repo.is_none() || self.read_only {
            return div().into_any_element();
        }
        if let Some(panel) = self.isolation_chat_panel.as_mut()
            && panel.clear_input
        {
            panel.clear_input = false;
            panel
                .input
                .update(cx, |state, cx| state.set_value("", window, cx));
        }
        let harness_steps = self
            .graph
            .as_ref()
            .map(|graph| {
                graph
                    .steps
                    .iter()
                    .filter(|step| step.kind == StepKind::Harness)
                    .count()
            })
            .unwrap_or(0);
        let mut section = div()
            .id("flow-isolation-section")
            .debug_selector(|| "flow-isolation-section".into())
            .flex()
            .flex_col()
            .gap(px(theme::scaled(6.)))
            .pt(px(theme::scaled(10.)))
            .border_t_1()
            .border_color(theme::hairline())
            .child(
                div()
                    .text_size(px(theme::font_micro()))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(theme::text_muted())
                    .child("Agent isolation"),
            );

        if let Some(problem) = &self.isolation_problem {
            section = section.child(
                div()
                    .debug_selector(|| "flow-isolation-problem".into())
                    .text_size(px(theme::font_sub()))
                    .text_color(theme::WARN)
                    .whitespace_normal()
                    .child(format!("The flow's agent policy cannot be used: {problem}")),
            );
            section = section.child(
                div()
                    .text_size(px(theme::font_micro()))
                    .text_color(theme::text_muted())
                    .whitespace_normal()
                    .child(
                        "Save is paused until the policy is fixed outside the editor or removed. \
                         Removing isolation deletes the broken policy file and clears the flow's \
                         agent assignments.",
                    ),
            );
            section = section.child(div().flex().flex_wrap().items_center().gap_x(px(6.)).child(
                action_link(
                    "flow-isolation-remove",
                    "Remove isolation",
                    Some(
                        "Delete the broken agent policy for this flow and clear its agent \
                             assignments.",
                    ),
                    cx.listener(|this, _, _, cx| this.remove_isolation(cx)),
                ),
            ));
        } else if let Some(info) = &self.isolation {
            let steps = info.policy.steps.join(", ");
            section = section.child(
                div()
                    .debug_selector(|| "flow-isolation-agent".into())
                    .font_family(theme::code_font())
                    .text_size(px(theme::font_mono_meta()))
                    .text_color(theme::text())
                    .whitespace_normal()
                    .child(format!(
                        "{} · revision {} · steps: {steps}",
                        info.policy.agent, info.policy.revision
                    )),
            );
            let skills = if info.policy.skills.len() == 1 && info.policy.skills[0] == "*" {
                "[\"*\"] (all installed on this machine at install time)".to_owned()
            } else if info.policy.skills.is_empty() {
                "[] (none)".to_owned()
            } else {
                format!(
                    "[{}]",
                    info.policy
                        .skills
                        .iter()
                        .map(|skill| format!("\"{skill}\""))
                        .collect::<Vec<_>>()
                        .join(", ")
                )
            };
            section = section.child(
                div()
                    .debug_selector(|| "flow-isolation-skills".into())
                    .text_size(px(theme::font_micro()))
                    .text_color(theme::text_dim())
                    .whitespace_normal()
                    .child(format!("Skills: {skills}")),
            );
            let capability = |name: &str, enabled: bool| {
                format!("{name} {}", if enabled { "on" } else { "off" })
            };
            let capabilities = [
                capability("web", info.policy.capabilities.web),
                capability("subagents", info.policy.capabilities.subagents),
                capability("workflow", info.policy.capabilities.workflow),
                capability("plan_mode", info.policy.capabilities.plan_mode),
                capability("plugins", info.policy.capabilities.plugins),
                capability("present", info.policy.capabilities.present),
            ]
            .join(" · ");
            section = section.child(
                div()
                    .debug_selector(|| "flow-isolation-capabilities".into())
                    .text_size(px(theme::font_micro()))
                    .text_color(theme::text_dim())
                    .whitespace_normal()
                    .child(format!("Capabilities: {capabilities}")),
            );
            let status = if let Some(error) = &info.last_error {
                format!("Install failed on this machine: {error}")
            } else if info.current && info.approved && info.outdated_dsh {
                "Installed, but its DSH preset is outdated; install it again.".to_owned()
            } else if info.current && info.approved {
                "Installed on this machine.".to_owned()
            } else if info.declined {
                "Not installed on this machine (declined).".to_owned()
            } else if info.approved {
                "Approved on this machine, not installed yet.".to_owned()
            } else {
                "Not installed on this machine. Installing needs your approval.".to_owned()
            };
            section = section.child(
                div()
                    .debug_selector(|| "flow-isolation-status".into())
                    .text_size(px(theme::font_sub()))
                    .text_color(if info.last_error.is_some() {
                        theme::WARN
                    } else {
                        theme::text_dim()
                    })
                    .whitespace_normal()
                    .child(status),
            );
            if !info.caveats.is_empty() {
                section = section.child(
                    div()
                        .debug_selector(|| "flow-isolation-caveats".into())
                        .text_size(px(theme::font_micro()))
                        .text_color(theme::text_dim())
                        .whitespace_normal()
                        .child(format!("Not fully enforced: {}", info.caveats.join("; "))),
                );
            }
            if let Some(delta) = self.isolation_delta()
                && !delta.is_empty()
            {
                let sync_active = self.isolation_sync_active();
                let mut block = div()
                    .id("flow-isolation-delta")
                    .debug_selector(|| "flow-isolation-delta".into())
                    .flex()
                    .flex_col()
                    .gap(px(theme::scaled(3.)))
                    .p(px(theme::scaled(8.)))
                    .rounded(px(6.))
                    .border_1()
                    .border_color(theme::WARN)
                    .bg(theme::well())
                    .child(
                        div()
                            .text_size(px(theme::font_micro()))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(theme::WARN)
                            .child("Policy update needed"),
                    );
                let manual = |id: &str| {
                    delta.outside.iter().find_map(|entry| {
                        (entry.step == id).then_some(&entry.reason).and_then(
                            |reason| match reason {
                                OutsideReason::ManualAgent(other) => Some(other.as_str()),
                                OutsideReason::Unassigned => None,
                            },
                        )
                    })
                };
                for id in &delta.add {
                    block = block.child(delta_line(format!(
                        "`{id}` joins the flow agent `{}`.",
                        delta.agent
                    )));
                }
                for entry in &delta.outside {
                    match &entry.reason {
                        OutsideReason::ManualAgent(other) => {
                            let leaves = delta.remove.iter().any(|id| id == &entry.step);
                            block = block.child(delta_line(if leaves {
                                format!(
                                    "`{}` leaves the flow agent `{}` and stays on manual agent \
                                     `{other}`.",
                                    entry.step, delta.agent
                                )
                            } else {
                                format!(
                                    "`{}` stays outside the flow agent `{}` on manual agent \
                                     `{other}`.",
                                    entry.step, delta.agent
                                )
                            }));
                        }
                        OutsideReason::Unassigned => {
                            if !delta.add.iter().any(|id| id == &entry.step) {
                                block = block.child(delta_line(format!(
                                    "`{}` joins the flow agent `{}` (its agent field is empty).",
                                    entry.step, delta.agent
                                )));
                            }
                        }
                    }
                }
                for id in &delta.remove {
                    if manual(id).is_none() {
                        block = block.child(delta_line(format!(
                            "`{id}` leaves the flow agent `{}`.",
                            delta.agent
                        )));
                    }
                }
                if sync_active {
                    block = block.child(
                        div()
                            .debug_selector(|| "flow-isolation-sync-confirmed".into())
                            .text_size(px(theme::font_micro()))
                            .text_color(theme::ADD)
                            .whitespace_normal()
                            .child(
                                "Update policy chosen: Save writes the flow and the policy \
                                 together at the next revision. Editing the graph again \
                                 clears this choice.",
                            ),
                    );
                } else {
                    let sync_possible = self
                        .graph
                        .as_ref()
                        .is_some_and(|graph| sync_policy_to_flow(&info.policy, graph).is_ok());
                    if sync_possible {
                        block = block.child(div().flex().items_center().gap_x(px(6.)).child(
                            action_link(
                                "flow-isolation-sync",
                                "Update policy to match flow",
                                Some(
                                    "Extend or shrink the policy to match the edited graph; \
                                     Save then writes the flow and policy together.",
                                ),
                                cx.listener(|this, _, _, cx| this.sync_isolation_policy(cx)),
                            ),
                        ));
                    } else {
                        block = block.child(
                            div()
                                .text_size(px(theme::font_sub()))
                                .text_color(theme::text_dim())
                                .whitespace_normal()
                                .child(
                                    "Updating the policy would leave no harness step assigned: \
                                     add a harness step, or use Remove isolation.",
                                ),
                        );
                    }
                }
                section = section.child(block);
            }
            let install_label = if info.current { "Reinstall" } else { "Install" };
            let mut actions =
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap_x(px(6.))
                    .child(action_link(
                        "flow-isolation-install",
                        install_label,
                        Some("Install this flow's agent on this machine."),
                        cx.listener(|this, _, _, cx| this.install_isolation(cx)),
                    ));
            if self.isolation_chat_panel.is_none() {
                actions = actions.child(action_link(
                    "flow-isolation-chat-open",
                    "Edit with Agent",
                    Some(
                        "Ask an agent to change this flow's policy: capabilities, skills or \
                         assigned steps.",
                    ),
                    cx.listener(|this, _, window, cx| this.open_isolation_chat(window, cx)),
                ));
            }
            if !info.approved && !info.declined {
                actions = actions.child(action_link(
                    "flow-isolation-decline",
                    "Decline",
                    Some(
                        "Do not install this flow's agent on this machine; it is not asked \
                         again.",
                    ),
                    cx.listener(|this, _, _, cx| this.decline_isolation(cx)),
                ));
            }
            actions = actions.child(action_link(
                "flow-isolation-remove",
                "Remove isolation",
                Some(
                    "Clear this flow's agent, delete its policy and remove the machine's \
                     definitions.",
                ),
                cx.listener(|this, _, _, cx| this.remove_isolation(cx)),
            ));
            section = section.child(actions);
        } else {
            // No committed policy: show the auto-proposal so the person sees
            // what Save will add, or offer Add isolation to an existing flow.
            let root = self
                .repo_root
                .clone()
                .or_else(|| self.repo.clone())
                .unwrap_or_default();
            let proposal = self
                .graph
                .as_ref()
                .and_then(|graph| propose_policy(&root, graph));
            match proposal {
                Some(policy) if harness_steps > 0 => {
                    let steps = policy.steps.len();
                    let text = if self.loaded.is_none() {
                        format!(
                            "No agent yet. Saving this new flow adds `{}` for {steps} harness \
                             step{} with every skill installed on this machine, and installs it \
                             here.",
                            policy.agent,
                            if steps == 1 { "" } else { "s" }
                        )
                    } else {
                        format!(
                            "No agent yet. Adding isolation gives this flow `{}` for {steps} \
                             harness step{} with every skill installed on this machine, and \
                             installs it here.",
                            policy.agent,
                            if steps == 1 { "" } else { "s" }
                        )
                    };
                    section = section.child(
                        div()
                            .debug_selector(|| "flow-isolation-proposal".into())
                            .text_size(px(theme::font_sub()))
                            .text_color(theme::text_dim())
                            .whitespace_normal()
                            .child(text),
                    );
                    if self.loaded.is_some() {
                        let mut actions = div()
                            .flex()
                            .flex_wrap()
                            .items_center()
                            .gap_x(px(6.))
                            .child(action_link(
                                "flow-isolation-add",
                                "Add isolation",
                                Some(
                                    "Give this flow its own agent and install it on this machine.",
                                ),
                                cx.listener(|this, _, _, cx| this.add_isolation(cx)),
                            ));
                        if self.isolation_chat_panel.is_none() {
                            actions = actions.child(action_link(
                                "flow-isolation-chat-open",
                                "Edit with Agent",
                                Some("Ask an agent to define this flow's policy before adding it."),
                                cx.listener(|this, _, window, cx| {
                                    this.open_isolation_chat(window, cx)
                                }),
                            ));
                        }
                        section = section.child(actions);
                    }
                }
                _ => {
                    section = section.child(
                        div()
                            .debug_selector(|| "flow-isolation-empty".into())
                            .text_size(px(theme::font_sub()))
                            .text_color(theme::text_dim())
                            .whitespace_normal()
                            .child("This flow has no harness step to give an agent."),
                    );
                }
            }
        }
        if let Some(panel) = &self.isolation_chat_panel {
            let applied = panel.pending.as_ref().is_some_and(|pending| {
                self.isolation.as_ref().is_some_and(|info| {
                    info.policy.content_hash() == pending.content_hash()
                        && info.current
                        && info.approved
                })
            });
            let mut chat = div()
                .id("flow-isolation-chat")
                .debug_selector(|| "flow-isolation-chat".into())
                .flex()
                .flex_col()
                .gap(px(theme::scaled(6.)))
                .p(px(theme::scaled(8.)))
                .rounded(px(6.))
                .border_1()
                .border_color(theme::hairline())
                .bg(theme::well())
                .child(
                    div()
                        .text_size(px(theme::font_micro()))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(theme::text_muted())
                        .child("Edit with Agent"),
                );
            if !panel.messages.is_empty() {
                let mut log = div()
                    .debug_selector(|| "flow-isolation-chat-log".into())
                    .flex()
                    .flex_col()
                    .gap(px(4.));
                for message in &panel.messages {
                    log = log.child(
                        div()
                            .text_size(px(theme::font_micro()))
                            .text_color(theme::text_dim())
                            .whitespace_normal()
                            .child(message.clone()),
                    );
                }
                chat = chat.child(log);
            }
            if let Some(summary) = &panel.summary {
                chat = chat.child(
                    div()
                        .debug_selector(|| "flow-isolation-summary".into())
                        .text_size(px(theme::font_sub()))
                        .text_color(theme::text())
                        .whitespace_normal()
                        .child(format!("Proposed: {summary}")),
                );
            }
            if panel.pending.is_some() {
                if applied {
                    chat = chat.child(
                        div()
                            .debug_selector(|| "flow-isolation-chat-applied".into())
                            .text_size(px(theme::font_micro()))
                            .text_color(theme::ADD)
                            .child("Applied to the flow."),
                    );
                } else {
                    chat =
                        chat.child(div().flex().items_center().gap_x(px(6.)).child(action_link(
                            "flow-isolation-chat-apply",
                            "Apply to flow",
                            Some(
                                "Save the proposed policy with the flow and install it on this \
                                 machine.",
                            ),
                            cx.listener(|this, _, _, cx| this.apply_isolation_proposal(cx)),
                        )));
                }
            }
            if let Some(error) = &panel.error {
                chat = chat.child(
                    div()
                        .debug_selector(|| "flow-isolation-chat-error".into())
                        .text_size(px(theme::font_sub()))
                        .text_color(theme::DANGER)
                        .whitespace_normal()
                        .child(error.clone()),
                );
            }
            let mut row = div()
                .flex()
                .items_center()
                .gap_x(px(6.))
                .w_full()
                .min_w_0()
                .child(div().flex_1().min_w_0().child(field::mono(
                    "flow-isolation-chat-input",
                    &panel.input,
                    window,
                    cx,
                )));
            if panel.busy {
                row = row.child(action_link(
                    "flow-isolation-chat-cancel",
                    "Cancel",
                    Some("Stop the running isolation session."),
                    cx.listener(|this, _, _, cx| this.cancel_isolation_chat(cx)),
                ));
            } else {
                row = row.child(action_link(
                    "flow-isolation-chat-send",
                    "Send",
                    Some("Ask the agent to change the policy."),
                    cx.listener(|this, _, _, cx| this.send_isolation_chat(cx)),
                ));
            }
            chat = chat.child(row).child(action_link(
                "flow-isolation-chat-close",
                "Close",
                None,
                cx.listener(|this, _, _, cx| this.close_isolation_chat_panel(cx)),
            ));
            section = section.child(chat);
        }
        if let Some(notice) = &self.isolation_notice {
            section = section.child(
                div()
                    .debug_selector(|| "flow-isolation-notice".into())
                    .text_size(px(theme::font_sub()))
                    .text_color(theme::text_dim())
                    .whitespace_normal()
                    .child(notice.clone()),
            );
        }
        if let Some(error) = &self.isolation_error {
            section = section.child(
                div()
                    .debug_selector(|| "flow-isolation-error".into())
                    .text_size(px(theme::font_sub()))
                    .text_color(theme::DANGER)
                    .whitespace_normal()
                    .child(error.clone()),
            );
        }
        section.into_any_element()
    }

    /// The selected step's dependencies as chips: one per other step in the
    /// graph, pressed to make the step wait for it.
    pub(super) fn dependency_row(&self, step: &Step, cx: &mut Context<Self>) -> AnyElement {
        let row = label_row("flow-step-depends", "Depends on", true)
            .debug_selector(|| "flow-step-depends".into());
        // Every step the selected one may wait for: the rest of the graph, in
        // the file's order. A step cannot wait for itself, and a cycle is what
        // `validate` refuses at save.
        let others: Vec<String> = self
            .graph
            .as_ref()
            .map(|graph| {
                graph
                    .steps
                    .iter()
                    .filter(|other| other.id != step.id)
                    .map(|other| other.id.clone())
                    .collect()
            })
            .unwrap_or_default();
        let has_others = !others.is_empty();
        let mut chips = div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap(px(6.))
            .flex_1()
            .min_w_0();
        // The two defaults first, then the steps: an omitted set is the file's
        // own order, an empty one is a root, and pressing a step names it.
        // Showing all three as chips is what makes a change of meaning visible
        // — a person can see which of the three the step is on (ADR-0018).
        chips = chips.child(mode_chip(
            "flow-step-depends-all".to_owned(),
            "All above".to_owned(),
            "Waits for every step declared before it".to_owned(),
            step.depends_on.is_none(),
            cx.listener(|this, _, window, cx| {
                this.edit_step(cx, |step| step.depends_on = None);
                this.refill_fields(window, cx);
                cx.notify();
            }),
        ));
        chips = chips.child(mode_chip(
            "flow-step-depends-none".to_owned(),
            "Nothing".to_owned(),
            "Waits for nothing: it can start with the run".to_owned(),
            step.depends_on.as_deref().is_some_and(<[String]>::is_empty),
            cx.listener(|this, _, window, cx| {
                this.edit_step(cx, |step| step.depends_on = Some(Vec::new()));
                this.refill_fields(window, cx);
                cx.notify();
            }),
        ));
        let has_dangling = step
            .named_dependencies()
            .iter()
            .any(|dependency| !others.contains(dependency));
        if !has_others && !has_dangling {
            chips = chips.child(quiet_word("No other steps yet."));
        }
        for id in others.iter() {
            let selected = step
                .named_dependencies()
                .iter()
                .any(|dependency| dependency == id);
            let selector = format!("flow-step-depends-{id}");
            let value = id.clone();
            let all_above = step.depends_on.is_none();
            chips = chips.child(step_chip(
                selector,
                id.clone(),
                if all_above {
                    format!(
                        "Waits for {id} via All above; press to name dependencies explicitly \
                         (only {id})"
                    )
                } else if selected {
                    format!("Waits for {id}; press to stop waiting for it")
                } else {
                    format!("Does not wait for {id}; press to wait for it")
                },
                selected,
                cx.listener(move |this, _, window, cx| {
                    let value = value.clone();
                    this.edit_step(cx, |step| {
                        // naming a step leaves the default: the set becomes
                        // exactly what is pressed
                        let named = step.depends_on.get_or_insert_with(Vec::new);
                        match named.iter().position(|id| id == &value) {
                            Some(at) => {
                                named.remove(at);
                            }
                            None => named.push(value),
                        }
                    });
                    this.refill_fields(window, cx);
                    cx.notify();
                }),
            ));
        }
        // Entries in an explicit `depends_on` list that name no step in this
        // graph (hand-edited TOML, a step deleted outside the editor) have no
        // chip above. Draw each one in danger styling with its own chip so the
        // person can remove just that name instead of resetting all deps.
        if let Some(named) = step.depends_on.as_deref() {
            let mut dangling: Vec<&str> = Vec::new();
            for dependency in named {
                if !others.contains(dependency) && !dangling.contains(&dependency.as_str()) {
                    dangling.push(dependency.as_str());
                }
            }
            for id in dangling {
                let selector = format!("flow-step-depends-{id}");
                let tooltip = format!("Unknown step {id}; press to remove it from dependencies");
                let value = id.to_owned();
                chips = chips.child(
                    div()
                        .id(SharedString::from(selector.clone()))
                        .debug_selector(move || selector.clone())
                        .a11y_button(tooltip.clone())
                        .tooltip(tooltip_text(tooltip))
                        .cursor_pointer()
                        .px(px(8.))
                        .py(px(3.))
                        .rounded(px(6.))
                        .border_1()
                        .border_color(theme::DANGER)
                        .bg(theme::danger_bg())
                        .text_size(px(theme::font_control()))
                        .font_family(theme::code_font())
                        .text_color(theme::DANGER)
                        .on_click(cx.listener(move |this, _, window, cx| {
                            let value = value.clone();
                            this.edit_step(cx, |step| {
                                if let Some(named) = step.depends_on.as_mut() {
                                    named.retain(|dep| dep != &value);
                                }
                            });
                            this.refill_fields(window, cx);
                            cx.notify();
                        }))
                        .child(format!("{id} \u{00d7}")),
                );
            }
        }
        row.child(chips).into_any_element()
    }

    /// The step's back-edges: one row per edge, then the row that adds one.
    ///
    /// An edge is not a dependency (ADR-0023): it never moves a step in the
    /// list, so it is edited beside the dependency chips rather than drawn as
    /// one. Each edge names the step the work returns to, the trigger that
    /// sends it, and how many rounds it may take.
    pub(super) fn edges_row(&self, step: &Step, cx: &mut Context<Self>) -> AnyElement {
        if step.kind == StepKind::Merge {
            return label_row("flow-step-edges", "Loops back", true)
                .debug_selector(|| "flow-step-edges".into())
                .child(quiet_word("A merge either lands or fails."))
                .into_any_element();
        }
        if step.kind == StepKind::Cleanup {
            return label_row("flow-step-edges", "Loops back", true)
                .debug_selector(|| "flow-step-edges".into())
                .child(quiet_word(
                    "The run's housekeeping runs once, at the close.",
                ))
                .into_any_element();
        }
        if step.kind == StepKind::Summary {
            return label_row("flow-step-edges", "Loops back", true)
                .debug_selector(|| "flow-step-edges".into())
                .child(quiet_word(
                    "The closing report is written once from the run's record.",
                ))
                .into_any_element();
        }
        let typed_question = step.kind == StepKind::Question
            && step.question_ask().is_some_and(QuestionAsk::is_typed);
        if typed_question && step.edges.is_empty() {
            return label_row("flow-step-edges", "Loops back", true)
                .debug_selector(|| "flow-step-edges".into())
                .child(quiet_word(
                    "A typed question proceeds to its dependents once answered; it has no answer edge.",
                ))
                .into_any_element();
        }
        let mut body = div()
            .debug_selector(|| "flow-step-edges".into())
            .flex()
            .flex_col()
            .gap(px(6.))
            .flex_1()
            .min_w_0();
        for (index, edge) in step.edges.iter().enumerate() {
            body = body.child(self.one_edge_row(step, index, edge, cx));
        }
        // A typed question has no yes/no answer, so it offers no new answer
        // edge; existing invalid edges stay visible so they can be removed.
        if !typed_question {
            body = body.child(self.add_edge_row(step, cx));
        }
        label_row("flow-step-edges-label", "Loops back", true)
            .child(body)
            .into_any_element()
    }

    /// One declared edge: where it goes, what sends it, how many rounds.
    fn one_edge_row(
        &self,
        step: &Step,
        index: usize,
        edge: &Edge,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        // Two lines: where the work returns and the cross that drops the loop,
        // then what sends it and how many rounds. The cross shares the target's
        // line because the chips wrap at a narrow inspector, and a cross left
        // at the end of a wrapped row is the first thing a short form clips.
        let head = div()
            .flex()
            .items_center()
            .gap(px(6.))
            .w_full()
            .child(
                div()
                    .id(SharedString::from(format!("flow-step-edge-select-{index}")))
                    .debug_selector({
                        let selector = format!("flow-step-edge-select-{index}");
                        move || selector.clone()
                    })
                    .a11y_button(format!("Focus the loop back to {} in the diagram", edge.to))
                    .cursor_pointer()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .font_family(theme::code_font())
                    .text_size(px(theme::font_mono_meta()))
                    .text_color(if self.focused_edge == Some(index) {
                        theme::accent_ink()
                    } else {
                        theme::text_dim()
                    })
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.toggle_edge_focus(index, cx);
                    }))
                    .child(format!("\u{2192} {}", edge.to)),
            )
            .child(step_chip(
                format!("flow-step-edge-{index}-remove"),
                "\u{00d7}".to_owned(),
                format!("Remove the loop back to {}", edge.to),
                false,
                cx.listener(move |this, _, window, cx| {
                    this.remove_edge(index, window, cx);
                }),
            ));
        let mut chips = div().flex().flex_wrap().items_center().gap(px(6.)).w_full();
        for trigger in Trigger::ALL
            .into_iter()
            .filter(|trigger| trigger.fits(step.kind))
        {
            let selected = edge.when == trigger;
            let selector = format!("flow-step-edge-{index}-{}", trigger.as_str());
            let accessible = format!(
                "Sends the work back when {}; {}",
                trigger.as_str(),
                if selected {
                    "already the trigger"
                } else {
                    "press to use it"
                }
            );
            chips = chips.child(step_chip(
                selector,
                trigger.as_str().to_owned(),
                accessible,
                selected,
                cx.listener(move |this, _, window, cx| {
                    this.set_edge_trigger(index, trigger, window, cx);
                }),
            ));
        }
        chips = chips.child(
            div()
                .flex_shrink_0()
                .text_size(px(theme::font_label()))
                .text_color(theme::text_muted())
                .child("max"),
        );
        for budget in [1u32, 2, 3, 5] {
            let selected = edge.budget() == budget;
            let selector = format!("flow-step-edge-{index}-max-{budget}");
            chips = chips.child(step_chip(
                selector,
                budget.to_string(),
                format!("{budget} rounds"),
                selected,
                cx.listener(move |this, _, window, cx| {
                    this.set_edge_budget(index, budget, window, cx);
                }),
            ));
        }
        chips = chips.child(
            div()
                .flex_shrink_0()
                .text_size(px(theme::font_label()))
                .text_color(theme::text_muted())
                .child("when spent"),
        );
        for exhausted in [OnExhausted::Block, OnExhausted::Continue] {
            let selected = edge.exhausted() == exhausted;
            let selector = format!("flow-step-edge-{index}-on-exhausted-{}", exhausted.as_str());
            let accessible = format!(
                "When the budget is spent: {}; {}",
                if exhausted == OnExhausted::Block {
                    "block the run"
                } else {
                    "let the run continue"
                },
                if selected {
                    "already chosen"
                } else {
                    "press to use it"
                }
            );
            chips = chips.child(step_chip(
                selector,
                exhausted.as_str().to_owned(),
                accessible,
                selected,
                cx.listener(move |this, _, window, cx| {
                    this.set_edge_exhausted(index, exhausted, window, cx);
                }),
            ));
        }
        div()
            .flex()
            .flex_col()
            .gap(px(6.))
            .w_full()
            .child(head)
            .child(chips)
            .into_any_element()
    }

    /// The row that adds an edge: every step that is not already a target.
    fn add_edge_row(&self, step: &Step, cx: &mut Context<Self>) -> AnyElement {
        let Some(graph) = self.graph.as_ref() else {
            return quiet_word("No graph loaded.");
        };
        let candidates: Vec<String> = graph
            .steps
            .iter()
            .filter(|candidate| candidate.id != step.id)
            .filter(|candidate| !step.edges.iter().any(|edge| edge.to == candidate.id))
            .map(|candidate| candidate.id.clone())
            .collect();
        if candidates.is_empty() {
            return quiet_word("Every other step is already a target.");
        }
        let mut chips = div().flex().flex_wrap().items_center().gap(px(6.));
        chips = chips.child(quiet_word("send the work back to"));
        for id in candidates {
            let selector = format!("flow-step-edge-add-{id}");
            let value = id.clone();
            let label = id.clone();
            chips = chips.child(step_chip(
                selector,
                label,
                format!("Add a loop back to {id}"),
                false,
                cx.listener(move |this, _, window, cx| {
                    this.add_edge(value.clone(), window, cx);
                }),
            ));
        }
        chips.into_any_element()
    }

    /// Add an edge from the selected step back to `target`.
    ///
    /// The trigger defaults to the natural one for the step's kind, because a
    /// person adding a loop already knows what sends it back: a gate loops on
    /// its exit code, a question on a no, a harness step on a changes verdict.
    fn add_edge(&mut self, target: String, window: &mut Window, cx: &mut Context<Self>) {
        self.edit_step(cx, |step| {
            let when = match step.kind {
                StepKind::Gate => Trigger::GateFailed,
                StepKind::Question => Trigger::AnswerNo,
                _ => Trigger::VerdictChanges,
            };
            step.edges.push(Edge {
                to: target,
                when,
                max: None,
                on_exhausted: None,
            });
        });
        self.refill_fields(window, cx);
        cx.notify();
    }

    /// Point edge `index` at a different trigger.
    fn set_edge_trigger(
        &mut self,
        index: usize,
        trigger: Trigger,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.edit_step(cx, |step| {
            if let Some(edge) = step.edges.get_mut(index) {
                edge.when = trigger;
            }
        });
        self.refill_fields(window, cx);
        cx.notify();
    }

    /// Set edge `index`'s round budget.
    fn set_edge_budget(
        &mut self,
        index: usize,
        budget: u32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.edit_step(cx, |step| {
            if let Some(edge) = step.edges.get_mut(index) {
                edge.max = Some(budget);
            }
        });
        self.refill_fields(window, cx);
        cx.notify();
    }

    /// Set what edge `index` does when its round budget is spent.
    ///
    /// The default `block` is written as an omitted field, so an edge that
    /// never chose one stays out of the file; `continue` is written explicitly.
    fn set_edge_exhausted(
        &mut self,
        index: usize,
        exhausted: OnExhausted,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.edit_step(cx, |step| {
            if let Some(edge) = step.edges.get_mut(index) {
                edge.on_exhausted = match exhausted {
                    OnExhausted::Block => None,
                    OnExhausted::Continue => Some(OnExhausted::Continue),
                };
            }
        });
        self.refill_fields(window, cx);
        cx.notify();
    }

    /// Remove edge `index`.
    fn remove_edge(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        self.edit_step(cx, |step| {
            if index < step.edges.len() {
                step.edges.remove(index);
            }
        });
        self.refill_fields(window, cx);
        cx.notify();
    }

    /// The graph-level structured settings: `[env]` rows and the `[repo_map]`
    /// fields, edited with the schema's own names and types only.
    pub(super) fn graph_settings_section(
        &self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let (Some(fields), Some(graph)) = (self.graph_fields.as_ref(), self.graph.as_ref()) else {
            return div().into_any_element();
        };
        let mut section = div()
            .id("flow-workflow-graph-settings")
            .debug_selector(|| "flow-workflow-graph-settings".into())
            .flex()
            .flex_col()
            .gap(px(theme::scaled(6.)))
            .pt(px(theme::scaled(10.)))
            .border_t_1()
            .border_color(theme::hairline());

        // ---- [env] rows ----
        let mut env = div()
            .id("flow-workflow-env")
            .debug_selector(|| "flow-workflow-env".into())
            .flex()
            .flex_col()
            .gap(px(4.))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .child(
                        div()
                            .flex_1()
                            .text_size(px(theme::font_micro()))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(theme::text_muted())
                            .child("Environment ([env])"),
                    )
                    .child(action_link(
                        "flow-workflow-env-add",
                        "Add variable",
                        Some(
                            "Add an environment variable every gate command runs with; PATH is \
                             prepended to the inherited PATH.",
                        ),
                        cx.listener(|this, _, _, cx| this.add_env_row(cx)),
                    )),
            )
            .child(
                div()
                    .text_size(px(theme::font_micro()))
                    .text_color(theme::text_dim())
                    .whitespace_normal()
                    .child(
                        "Every gate command inherits these values; PATH is prepended. A name \
                         cannot be empty or contain `=`.",
                    ),
            );
        if fields.env_rows.is_empty() {
            env = env.child(
                div()
                    .debug_selector(|| "flow-workflow-env-empty".into())
                    .text_size(px(theme::font_sub()))
                    .text_color(theme::text_muted())
                    .child("No environment variables in this flow."),
            );
        }
        for (index, row) in fields.env_rows.iter().enumerate() {
            let key_value = row.key.read(cx).value().to_string();
            env = env.child(
                div()
                    .id(SharedString::from(format!("flow-env-row-{index}")))
                    .debug_selector({
                        let selector = format!("flow-env-row-{index}");
                        move || selector.clone()
                    })
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .min_h(px(theme::scaled(38.)))
                    .child(div().flex_1().min_w_0().child(field::mono(
                        format!("flow-env-key-{index}"),
                        &row.key,
                        window,
                        cx,
                    )))
                    .child(
                        div()
                            .flex_shrink_0()
                            .font_family(theme::code_font())
                            .text_size(px(theme::font_mono_meta()))
                            .text_color(theme::text_muted())
                            .child("="),
                    )
                    .child(div().flex_1().min_w_0().child(field::mono(
                        format!("flow-env-value-{index}"),
                        &row.value,
                        window,
                        cx,
                    )))
                    .child(step_chip(
                        format!("flow-env-remove-{index}"),
                        "\u{00d7}".to_owned(),
                        format!("Remove the environment variable `{key_value}`"),
                        false,
                        cx.listener(move |this, _, _, cx| {
                            this.remove_env_row(key_value.clone(), cx);
                        }),
                    )),
            );
        }
        section = section.child(env);

        // ---- [repo_map] fields ----
        let enabled_values: [(&'static str, Option<bool>); 3] =
            [("default", None), ("on", Some(true)), ("off", Some(false))];
        let mut enabled_chips = div().flex().flex_wrap().items_center().gap(px(6.));
        for (label, value) in enabled_values {
            enabled_chips = enabled_chips.child(mode_chip(
                format!("flow-repo-map-enabled-{label}"),
                label.to_owned(),
                format!(
                    "Repository map {}; press to {}",
                    if value.is_none() {
                        "uses the schema default (on)"
                    } else if value == Some(true) {
                        "on"
                    } else {
                        "off"
                    },
                    if graph.repo_map.enabled == value {
                        "keep this choice"
                    } else {
                        "use it"
                    }
                ),
                graph.repo_map.enabled == value,
                cx.listener(move |this, _, _, cx| {
                    this.set_repo_map_enabled(value, cx);
                }),
            ));
        }
        let mode_values: [(&'static str, Option<RepoMapMode>); 6] = [
            ("default", None),
            ("auto", Some(RepoMapMode::Auto)),
            ("command", Some(RepoMapMode::Command)),
            ("ctags", Some(RepoMapMode::Ctags)),
            ("manifest", Some(RepoMapMode::Manifest)),
            ("off", Some(RepoMapMode::Off)),
        ];
        let mut mode_chips = div().flex().flex_wrap().items_center().gap(px(6.));
        for (label, value) in mode_values {
            mode_chips = mode_chips.child(mode_chip(
                format!("flow-repo-map-mode-{label}"),
                label.to_owned(),
                format!(
                    "Repository map strategy {label}; press to {}",
                    if graph.repo_map.mode == value {
                        "keep this choice"
                    } else {
                        "use it"
                    }
                ),
                graph.repo_map.mode == value,
                cx.listener(move |this, _, _, cx| {
                    this.set_repo_map_mode(value, cx);
                }),
            ));
        }

        let mut repo_map = div()
            .id("flow-workflow-repo-map")
            .debug_selector(|| "flow-workflow-repo-map".into())
            .flex()
            .flex_col()
            .gap(px(4.))
            .child(
                div()
                    .text_size(px(theme::font_micro()))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(theme::text_muted())
                    .child("Repository map ([repo_map])"),
            )
            .child(
                label_row("flow-repo-map-enabled-row", "Enabled", true)
                    .debug_selector(|| "flow-workflow-repo-map-enabled".into())
                    .child(enabled_chips),
            )
            .child(
                label_row("flow-repo-map-mode-row", "Mode", true)
                    .debug_selector(|| "flow-workflow-repo-map-mode".into())
                    .child(mode_chips),
            )
            .child(
                label_row("flow-repo-map-cmd-row", "Map command", false).child(
                    div().flex_1().min_w_0().child(field::mono(
                        "flow-field-repo-map-cmd",
                        &fields.repo_map_cmd,
                        window,
                        cx,
                    )),
                ),
            )
            .child(
                label_row("flow-repo-map-command-row", "Table command", false).child(
                    div().flex_1().min_w_0().child(field::mono(
                        "flow-field-repo-map-command",
                        &fields.repo_map_command,
                        window,
                        cx,
                    )),
                ),
            )
            .child(
                label_row("flow-repo-map-max-bytes-row", "Max bytes", false).child(
                    div().flex_1().min_w_0().child(field::mono(
                        "flow-field-repo-map-max-bytes",
                        &fields.repo_map_max_bytes,
                        window,
                        cx,
                    )),
                ),
            )
            .child(
                label_row("flow-repo-map-timeout-row", "Timeout, seconds", false).child(
                    div().flex_1().min_w_0().child(field::mono(
                        "flow-field-repo-map-timeout",
                        &fields.repo_map_timeout,
                        window,
                        cx,
                    )),
                ),
            );
        if let Some(short) = graph.repo_map_cmd.as_deref()
            && let Some(long) = graph.repo_map.command.as_deref()
            && short.trim() != long.trim()
        {
            repo_map = repo_map.child(
                div()
                    .text_size(px(theme::font_micro()))
                    .text_color(theme::WARN)
                    .whitespace_normal()
                    .child(
                        "repo_map_cmd and [repo_map] command name different commands; keep one.",
                    ),
            );
        }
        section = section.child(repo_map);
        section.into_any_element()
    }
}

/// One line of the policy delta: which step joins or leaves the flow agent.
fn delta_line(text: String) -> AnyElement {
    div()
        .font_family(theme::code_font())
        .text_size(px(theme::font_micro()))
        .text_color(theme::text())
        .whitespace_normal()
        .child(text)
        .into_any_element()
}
