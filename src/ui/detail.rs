//! The detail pane: the run's head and its three tabs, and the repository
//! detail's wrapper (the flow view draws its own page header; the flow-scoped
//! editor gets the design's Back to flows / flow-name / repository-counts
//! head).
//!
//! The run's head carries the title at 22/600, the state, the run's own actions
//! and the ✕ that closes it; the tab strip is the shell's 42 with the 2 px accent
//! underline. The tab bodies are the screens: the Run tab is
//! [`crate::ui::run`]'s, and Changes and Documents are their own entities.

use gpui::prelude::*;
use gpui::{AnyElement, Context, FontWeight, SharedString, Window, div, px, relative};

use gpui_kit::TestSupportExt as _;
use warpui_kit_core::{A11y as _, controls, icon, shell};

use crate::store::{self, Run, RunState};
use crate::theme;
use crate::ui::plural;
use crate::ui::runs::{state_hue, state_icon};
use crate::ui::screens::Screen;
use crate::ui::view_state::RunTab;
use crate::ui::window::FlowApp;

impl FlowApp {
    // ---- the run ----------------------------------------------------------

    /// The open run's pane: head, tabs, and the open tab's body.
    pub(crate) fn render_run_pane(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let Some(key) = self.selected_run.clone() else {
            return self.render_no_run();
        };
        // The run is borrowed from the scan, never cloned into the frame: a
        // `Run` carries its spec, task rows and steps. Only the three cheap
        // fields the screen mutates around are copied, and the borrow ends
        // before the frame starts.
        let Some(prep) = self.snapshot.find(&key).map(|run| crate::ui::run::RunPrep {
            dir: run.dir.clone(),
            key: run.key.clone(),
            question: run.question.clone(),
        }) else {
            return self.render_no_run();
        };
        self.prepare_run_body(prep, window, cx);
        let Some(run) = self.snapshot.find(&key) else {
            return self.render_no_run();
        };
        let tab = self.run_tab().unwrap_or(RunTab::Run);
        let body = match tab {
            RunTab::Run => self.render_run_body(run, window, cx),
            other => self.screens.render(other.screen()),
        };
        let mut pane = div()
            .id("flow-detail")
            .debug_selector(|| "flow-detail".into())
            .flex()
            .flex_col()
            .flex_1()
            .min_w_0()
            .h_full()
            .min_h_0()
            .bg(theme::panel())
            .child(self.render_run_head(run, tab, cx));
        // The one read-only explanation band lives under the run head, not in
        // the Run tab's body, so a request or result stays visible while the
        // person checks Changes or Documents.
        if let Some(band) = self.render_explain_band(run, cx) {
            pane = pane.child(band);
        }
        pane.child(
            div()
                .flex()
                .flex_col()
                .flex_1()
                .min_h_0()
                .bg(theme::surface())
                .child(body),
        )
        .into_any_element()
    }

    /// The run's head: the title, the state, the run's own actions and the ✕,
    /// then the sub line and the three tabs.
    fn render_run_head(&self, run: &Run, tab: RunTab, cx: &mut Context<Self>) -> AnyElement {
        let selected = run.key.clone();
        let mut sub = div()
            .debug_selector(|| "flow-run-meta".into())
            .flex()
            .flex_wrap()
            .items_center()
            .gap(px(9.))
            .text_size(px(theme::font_sub()))
            .text_color(theme::text_dim())
            .child(
                div()
                    .text_size(px(theme::font_sub()))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(theme::text())
                    .child(crate::ui::window::repo_label(&run.key.repo)),
            )
            .child(div().text_color(theme::line_strong()).child("·"))
            .child(
                div()
                    .font_family(theme::code_font())
                    .text_size(px(theme::font_mono_meta()))
                    .text_color(theme::text_dim())
                    .child(run.key.id.clone()),
            );
        if run.workflow.trim() != "—" && !run.workflow.trim().is_empty() {
            sub = sub
                .child(div().text_color(theme::line_strong()).child("·"))
                .child(
                    div()
                        .debug_selector(|| "flow-run-workflow-pill".into())
                        .flex()
                        .items_center()
                        .gap(px(5.))
                        .h(px(theme::scaled(24.)))
                        .px(px(8.))
                        .rounded(px(6.))
                        .bg(theme::well())
                        .child(icon(
                            "icons/icon-chart.svg",
                            px(theme::scaled(13.)),
                            theme::BRANCH,
                        ))
                        .child(
                            div()
                                .font_family(theme::code_font())
                                .text_size(px(theme::font_mono_meta()))
                                .text_color(theme::text_dim())
                                .child(run.workflow.clone()),
                        ),
                );
        }
        sub = sub
            .child(div().text_color(theme::line_strong()).child("·"))
            .child(div().child(match run.age() {
                Some(age) if age == "now" => "Updated now".to_owned(),
                Some(age) => format!("Updated {age} ago"),
                None => "no timestamp".to_owned(),
            }));

        let mut tabs = div()
            .debug_selector(|| "flow-run-tabs".into())
            .flex()
            .items_end()
            .gap_0p5()
            .child(run_tab(RunTab::Run, tab, cx))
            .child(run_tab(RunTab::Changes, tab, cx))
            .child(run_tab(RunTab::Documents, tab, cx));

        div()
            .id("flow-run-head")
            .debug_selector(|| "flow-run-head".into())
            .flex_shrink_0()
            .flex()
            .flex_col()
            .px(px(theme::scaled(shell::DETAIL_PADDING)))
            .pt(px(16.))
            .bg(theme::panel())
            .border_b_1()
            .border_color(theme::hairline())
            .child(
                div()
                    .id("flow-run-back")
                    .debug_selector(|| "flow-run-back".into())
                    .role(gpui::Role::Button)
                    .aria_label("Back to Runs")
                    .test_support()
                    .cursor_pointer()
                    .tab_index(0)
                    .focus_visible(|style| style.bg(theme::raised()))
                    .flex()
                    .items_center()
                    .gap(px(4.))
                    .h(px(theme::scaled(24.)))
                    .mb(px(2.))
                    .text_size(px(theme::font_sub()))
                    .text_color(theme::text_muted())
                    .hover(|style| style.text_color(theme::text()))
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.close_detail(cx);
                        cx.notify();
                    }))
                    .child(icon(
                        "icons/icon-arrow-left.svg",
                        px(theme::icon_tiny()),
                        theme::text_muted(),
                    ))
                    .child("Runs"),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(10.))
                    .mt(px(2.))
                    .min_h(px(theme::scaled(34.)))
                    .child(
                        div()
                            .debug_selector(|| "flow-run-title".into())
                            .flex_1()
                            .min_w_0()
                            .whitespace_normal()
                            .line_clamp(2)
                            .text_size(px(theme::font_screen_title()))
                            .font_weight(FontWeight::SEMIBOLD)
                            .line_height(relative(1.27))
                            .text_color(theme::text())
                            .child(run.title.clone()),
                    )
                    .child(state_pill(run, self.driving(&run.key)))
                    .child(self.render_run_actions(run, cx)),
            )
            .child(sub.mt(px(7.)))
            .child({
                tabs = tabs.on_mouse_down(
                    gpui::MouseButton::Left,
                    cx.listener(|this, _, window, cx| {
                        window.focus(&this.run_focus, cx);
                    }),
                );
                tabs
            })
            .child(div().debug_selector(move || format!("run-{}", selected.id)))
            .into_any_element()
    }

    // ---- the repository ---------------------------------------------------

    /// The repository detail: the repository flow view by default, or the
    /// flow-scoped workflow editor opened from a flow card or the Run rail's
    /// Template action. The flow view draws its own page header and strip; the
    /// editor gets the design's Back to flows / flow-name / repository-counts
    /// header here.
    pub(crate) fn render_repo_detail(
        &mut self,
        _window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let Some(repo) = self.repo_in_focus() else {
            return self.render_no_run();
        };
        let editor = self.screen == Some(Screen::Workflow);
        let body = if editor {
            self.screens.render(Screen::Workflow)
        } else {
            self.screens.render(Screen::RepoFlows)
        };
        let mut pane = div()
            .id("flow-repo-detail")
            .debug_selector(|| "flow-repo-detail".into())
            .flex()
            .flex_col()
            .flex_1()
            .min_w_0()
            .h_full()
            .min_h_0()
            .bg(theme::panel());
        if editor {
            let repo_name = crate::ui::window::repo_label(&repo);
            let route = self.flow_route.clone().filter(|route| route.repo == repo);
            let flow = route.as_ref().and_then(|route| {
                self.snapshot
                    .repo(&repo)?
                    .flows
                    .iter()
                    .find(|flow| flow.path == route.path)
                    .cloned()
            });
            let title = flow
                .as_ref()
                .map(store::FlowView::label)
                .or_else(|| {
                    route.as_ref().map(|route| {
                        route
                            .path
                            .file_stem()
                            .map(|stem| stem.to_string_lossy().into_owned())
                            .unwrap_or_else(|| "flow".to_owned())
                    })
                })
                .unwrap_or_else(|| "Flow".to_owned());
            let (steps, gates) = flow
                .as_ref()
                .map(|flow| (flow.steps, flow.gates))
                .unwrap_or((0, 0));
            let meta = format!(
                "{repo_name} · {} · {}",
                plural(steps, "step"),
                plural(gates, "gate")
            );
            let back = div()
                .id("flow-repo-back")
                .debug_selector(|| "flow-repo-back".into())
                .a11y_button("Back to flows")
                .test_support()
                .cursor_pointer()
                .tab_index(0)
                .self_start()
                .flex_shrink_0()
                .flex()
                .items_center()
                .gap(px(4.))
                .h(px(theme::scaled(24.)))
                .rounded(px(4.))
                .text_size(px(theme::font_sub()))
                .text_color(theme::text_muted())
                .hover(|style| style.text_color(theme::text()))
                .focus_visible(|style| style.text_color(theme::text()).bg(theme::raised()))
                .on_click(cx.listener(|this, _, window, cx| {
                    this.flow_editor_back(window, cx);
                }))
                .on_key_down(cx.listener(|this, event: &gpui::KeyDownEvent, window, cx| {
                    if matches!(event.keystroke.key.as_str(), "enter" | "space" | " ") {
                        this.flow_editor_back(window, cx);
                        cx.stop_propagation();
                    }
                }))
                .child(div().flex_shrink_0().child("←"))
                .child(div().child("Back to flows"));
            let title_row = div()
                .flex()
                .items_center()
                .gap(px(10.))
                .w_full()
                .min_w_0()
                .child(
                    div()
                        .id("flow-repo-title")
                        .debug_selector(|| "flow-repo-title".into())
                        .flex_1()
                        .min_w_0()
                        .truncate()
                        .text_size(px(theme::font_screen_title()))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(theme::text())
                        .child(title),
                )
                .child(
                    controls::button(
                        "flow-repo-station",
                        "Open in Station",
                        controls::BtnKind::Chip,
                        theme::accent(),
                        theme::font_control(),
                        true,
                        cx.listener(move |_, _, _, _| {
                            if let Err(error) = warpui_kit_platform::sibling::open("warp-station") {
                                tracing::warn!("could not launch warp-station: {error}");
                            }
                        }),
                    )
                    .into_any_element(),
                );
            pane = pane.child(
                div()
                    .id("flow-repo-head")
                    .debug_selector(|| "flow-repo-head".into())
                    .flex_shrink_0()
                    .flex()
                    .flex_col()
                    .gap(px(5.))
                    .px(px(theme::scaled(shell::DETAIL_PADDING)))
                    .pt(px(theme::scaled(14.)))
                    .pb(px(theme::scaled(12.)))
                    .bg(theme::panel())
                    .border_b_1()
                    .border_color(theme::hairline())
                    .child(back)
                    .child(title_row)
                    .child(
                        div()
                            .debug_selector(|| "flow-repo-path".into())
                            .flex()
                            .items_center()
                            .gap(px(6.))
                            .text_size(px(theme::font_sub()))
                            .text_color(theme::text_muted())
                            .child(icon(
                                "icons/icon-folder.svg",
                                px(theme::icon_small()),
                                theme::text_muted(),
                            ))
                            .child(meta),
                    ),
            );
        }
        pane.child(body).into_any_element()
    }

    /// The repository the Repos section is looking at: the selected row, or the
    /// first configured one so the section always has something to show.
    pub(crate) fn repo_in_focus(&self) -> Option<std::path::PathBuf> {
        self.selected_repo
            .clone()
            .or_else(|| self.snapshot.repos.first().map(|repo| repo.path.clone()))
    }
}

/// The state pill: the lane's word in its hue, with the spinner only while
/// this window's worker is driving the run. A record that says `running` with
/// no worker behind it is a takeover — a spinner there would claim motion the
/// window cannot see.
fn state_pill(run: &Run, driving: bool) -> AnyElement {
    let (hue, word, glyph, spinning) =
        if run.waiting_for_door && !driving && !run.status.is_terminal() {
            // Waiting for warp-agent's door is a warning about the environment,
            // not a person's turn and not a failing step.
            (
                theme::WARN,
                "warning".to_owned(),
                "icons/icon-info.svg",
                false,
            )
        } else {
            let hue = state_hue(run.column);
            let word = if run.question.is_some() && !run.status.is_terminal() {
                "waiting on you".to_owned()
            } else if matches!(
                run.status,
                RunState::Paused | RunState::Abandoned | RunState::Done
            ) {
                run.status.as_str().to_owned()
            } else {
                run.column.state_word().to_owned()
            };
            (
                hue,
                word,
                state_icon(run.column),
                driving && run.column == store::Column::Running,
            )
        };
    // The Run head names the lane the way the design does: a capitalised word
    // in the pill, while the list and board keep the quiet lowercase vocabulary.
    let shown = {
        let mut chars = word.chars();
        match chars.next() {
            Some(first) => first.to_uppercase().collect::<String>() + chars.as_str(),
            None => word,
        }
    };
    div()
        .flex_shrink_0()
        .flex()
        .items_center()
        .gap(px(5.))
        .h(px(theme::scaled(theme::PILL_HEIGHT)))
        .px(px(8.))
        .rounded(px(999.))
        .bg(theme::tint(hue))
        .text_color(hue)
        .text_size(px(theme::font_meta()))
        .font_weight(FontWeight::MEDIUM)
        .child(if spinning {
            motion_spinner()
        } else {
            icon(glyph, px(theme::icon_tiny()), hue).into_any_element()
        })
        .child(shown)
        .into_any_element()
}

/// The family's spinner at a pill's size.
fn motion_spinner() -> AnyElement {
    warpui_kit_core::motion::spinner(
        "flow-run-spinner",
        "icons/icon-spinner.svg",
        px(theme::icon_tiny()),
        theme::BEHIND,
    )
}

/// One run tab. The strip carries the three names only, as the design does.
fn run_tab(tab: RunTab, open: RunTab, cx: &mut Context<FlowApp>) -> AnyElement {
    let selected = tab == open;
    let selector = format!("flow-nav-{}", tab.key());
    shell::detail_tab(SharedString::from(selector.clone()), tab.label(), selected)
        .debug_selector(move || selector.clone())
        .a11y_tab(tab.label(), selected)
        .test_support()
        .tab_index(0)
        .focus_visible(|style| style.bg(theme::raised()))
        .on_click(cx.listener(move |this, _, window, cx| {
            this.open_run_tab(tab, window, cx);
        }))
        .into_any_element()
}
