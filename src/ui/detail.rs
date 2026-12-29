//! The detail pane: the run's head and its three tabs, and the repository
//! detail's wrapper (the flow view draws its own page header; the flow-scoped
//! editor gets the one page head — Back to <repo>, the flow's name and
//! `N steps · M gates · revision R`).
//!
//! The run's head carries the title at 22/600, the state, the run's own actions
//! and the ✕ that closes it; the tab strip is the shell's 42 with the 2 px accent
//! underline. The tab bodies are the screens: the Run tab is
//! [`crate::ui::run`]'s, and Changes and Documents are their own entities.

use std::time::SystemTime;

use gpui::prelude::*;
use gpui::{
    AnyElement, ClipboardItem, Context, FontWeight, SharedString, Window, div, px, relative,
};

use gpui_kit::TestSupportExt as _;
use warpui_kit_core::tooltip::tooltip_text;
use warpui_kit_core::{A11y as _, controls, icon, shell};

use crate::store::{self, Run, RunState};
use crate::theme;
use crate::ui::plural;
use crate::ui::run_timing::RunTiming;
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
        let branch_task = run.task_rows.iter().find(|task| {
            task.branch
                .as_deref()
                .is_some_and(|branch| !branch.trim().is_empty())
        });
        let branch_count = run
            .task_rows
            .iter()
            .filter(|task| {
                task.branch
                    .as_deref()
                    .is_some_and(|branch| !branch.trim().is_empty())
            })
            .count();
        let existing_worktrees = run
            .task_rows
            .iter()
            .filter(|task| task.worktree.is_some())
            .count();
        let timing = RunTiming::read(run, SystemTime::now());
        let updated = match run.age() {
            Some(age) if age == "now" => "Updated now".to_owned(),
            Some(age) => format!("Updated {age} ago"),
            None => "no timestamp".to_owned(),
        };

        let mut facts = div()
            .flex()
            .items_center()
            .gap(px(theme::scaled(14.)))
            .min_h(px(theme::scaled(28.)))
            .min_w_0()
            .child(
                div()
                    .min_w_0()
                    .truncate()
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_size(px(theme::font_sub()))
                    .text_color(theme::text())
                    .child(crate::ui::window::repo_label(&run.key.repo)),
            );
        if let Some(branch) = branch_task
            .and_then(|task| task.branch.as_deref())
            .map(str::trim)
            .filter(|branch| !branch.is_empty())
        {
            let mut pill = div()
                .id("flow-run-branch")
                .debug_selector(|| "flow-run-branch".into())
                .test_support()
                .flex()
                .items_center()
                .gap(px(theme::scaled(6.)))
                .min_w_0()
                .h(px(theme::scaled(28.)))
                .px(px(theme::scaled(9.)))
                .rounded(px(theme::scaled(6.)))
                .border_1()
                .border_color(theme::hairline())
                .bg(theme::well())
                .role(gpui::Role::Status)
                .aria_label(branch.to_owned())
                .tooltip(tooltip_text(format!("Branch: {branch}")))
                .child(icon(
                    "icons/icon-branch.svg",
                    px(theme::icon_small()),
                    theme::BRANCH,
                ))
                .child(
                    div()
                        .min_w_0()
                        .truncate()
                        .font_family(theme::code_font())
                        .text_size(px(theme::font_mono_meta()))
                        .text_color(theme::text())
                        .child(branch.to_owned()),
                );
            if branch_count > 1 {
                pill = pill.child(
                    div()
                        .flex_shrink_0()
                        .font_family(theme::code_font())
                        .text_size(px(theme::font_mono_meta()))
                        .text_color(theme::text_muted())
                        .child(format!("+{}", branch_count - 1)),
                );
            }
            facts = facts.child(pill);
        }
        if let Some(worktree) = branch_task.and_then(|task| task.worktree.as_deref()) {
            let name = worktree
                .file_name()
                .map(|name| name.to_string_lossy().into_owned())
                .unwrap_or_else(|| worktree.display().to_string());
            let mut pill = div()
                .id("flow-run-worktree")
                .debug_selector(|| "flow-run-worktree".into())
                .test_support()
                .flex()
                .items_center()
                .gap(px(theme::scaled(6.)))
                .min_w_0()
                .h(px(theme::scaled(28.)))
                .px(px(theme::scaled(9.)))
                .rounded(px(theme::scaled(6.)))
                .border_1()
                .border_color(theme::hairline())
                .bg(theme::well())
                .role(gpui::Role::Status)
                .aria_label(name.clone())
                .tooltip(tooltip_text(format!("Worktree: {}", worktree.display())))
                .child(icon(
                    "icons/icon-worktree.svg",
                    px(theme::icon_small()),
                    theme::BRANCH,
                ))
                .child(
                    div()
                        .min_w_0()
                        .truncate()
                        .font_family(theme::code_font())
                        .text_size(px(theme::font_mono_meta()))
                        .text_color(theme::text())
                        .child(name),
                );
            if existing_worktrees > 1 {
                pill = pill.child(
                    div()
                        .flex_shrink_0()
                        .font_family(theme::code_font())
                        .text_size(px(theme::font_mono_meta()))
                        .text_color(theme::text_muted())
                        .child(format!("+{}", existing_worktrees - 1)),
                );
            }
            facts = facts.child(pill);
        }
        // The timing block owns the updated line when the record carries a
        // start. A run with no readable `started:` keeps the old right-aligned
        // age, so no head loses its freshness fact.
        if timing.is_none() {
            facts = facts.child(div().flex_1()).child(
                div()
                    .flex_shrink_0()
                    .whitespace_nowrap()
                    .text_size(px(theme::font_sub()))
                    .text_color(theme::text_dim())
                    .child(updated.clone()),
            );
        }

        let copy_id = run.key.id.clone();
        let copy_id_key = run.key.id.clone();
        let mut ids = div()
            .flex()
            .items_center()
            .gap(px(theme::scaled(14.)))
            .min_h(px(theme::scaled(22.)))
            .min_w_0()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(theme::scaled(7.)))
                    .min_w_0()
                    .child(icon(
                        "icons/icon-hash.svg",
                        px(theme::icon_small()),
                        theme::text_muted(),
                    ))
                    .child(
                        div()
                            .id("flow-run-id")
                            .min_w_0()
                            .truncate()
                            .role(gpui::Role::Status)
                            .aria_label(run.key.id.clone())
                            .test_support()
                            .font_family(theme::code_font())
                            .text_size(px(theme::font_sub()))
                            .text_color(theme::text_dim())
                            .child(run.key.id.clone()),
                    )
                    .child(
                        div()
                            .id("flow-run-copy-id")
                            .debug_selector(|| "flow-run-copy-id".into())
                            .role(gpui::Role::Button)
                            .aria_label("Copy run id")
                            .test_support()
                            .cursor_pointer()
                            .tab_index(0)
                            .focus_visible(|style| style.bg(theme::raised()))
                            .flex()
                            .items_center()
                            .justify_center()
                            .w(px(theme::scaled(22.)))
                            .h(px(theme::scaled(22.)))
                            .rounded(px(theme::scaled(4.)))
                            .hover(|style| style.bg(theme::raised()))
                            .on_click(cx.listener(move |_, _, _, cx| {
                                cx.write_to_clipboard(ClipboardItem::new_string(copy_id.clone()));
                            }))
                            .on_key_down(cx.listener(
                                move |_, event: &gpui::KeyDownEvent, _, cx| {
                                    if matches!(
                                        event.keystroke.key.as_str(),
                                        "enter" | "space" | " "
                                    ) {
                                        cx.write_to_clipboard(ClipboardItem::new_string(
                                            copy_id_key.clone(),
                                        ));
                                        cx.stop_propagation();
                                    }
                                },
                            ))
                            .child(icon(
                                "icons/icon-copy.svg",
                                px(theme::icon_tiny()),
                                theme::text_muted(),
                            )),
                    ),
            );
        if run.workflow.trim() != "—" && !run.workflow.trim().is_empty() {
            ids = ids.child(
                div()
                    .id("flow-run-flow")
                    .debug_selector(|| "flow-run-workflow-pill".into())
                    .role(gpui::Role::Status)
                    .aria_label(run.workflow.clone())
                    .test_support()
                    .flex()
                    .flex_shrink_0()
                    .items_center()
                    .gap(px(theme::scaled(7.)))
                    .child(icon(
                        "icons/icon-chart.svg",
                        px(theme::icon_small()),
                        theme::text_muted(),
                    ))
                    .child(
                        div()
                            .font_family(theme::code_font())
                            .text_size(px(theme::font_sub()))
                            .text_color(theme::text_dim())
                            .child(run.workflow.clone()),
                    ),
            );
        }

        let sub = div()
            .debug_selector(|| "flow-run-meta".into())
            .flex()
            .flex_col()
            .gap(px(theme::scaled(5.)))
            .mt(px(theme::scaled(7.)))
            .flex_1()
            .min_w_0()
            .child(facts)
            .child(ids);

        // The left column keeps the chips and ids; the right column carries
        // the tail of the heading: the elapsed total, its start/now line, the
        // phase bar and the freshness fact. The status pill and the run's
        // actions stay above both, in the title row.
        let mut meta = div()
            .debug_selector(|| "flow-run-meta-row".into())
            .flex()
            .items_start()
            .gap(px(theme::scaled(20.)))
            .min_w_0()
            .child(sub);
        if let Some(timing) = &timing {
            meta = meta.child(run_timing_block(timing, &updated));
        }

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
                    .on_key_down(cx.listener(|this, event: &gpui::KeyDownEvent, window, cx| {
                        if matches!(event.keystroke.key.as_str(), "enter" | "space" | " ") {
                            this.close_detail(cx);
                            this.focus_screen(window, cx);
                            cx.stop_propagation();
                        }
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
                            // The run's own name is the page's one heading: a
                            // screen reader announces it, and a probe can find
                            // it by its real identity rather than a selector.
                            .id("flow-run-heading")
                            .role(gpui::Role::Heading)
                            .aria_label(run.title.clone())
                            .test_support()
                            .flex_1()
                            .min_w_0()
                            .whitespace_normal()
                            .line_clamp(2)
                            .text_size(px(theme::font_screen_title()))
                            .font_weight(FontWeight::SEMIBOLD)
                            .line_height(relative(1.3))
                            .text_color(theme::text())
                            .child(run.title.clone()),
                    )
                    .child(state_pill(run, self.driving(&run.key)))
                    .when(run.archived, |row| row.child(archived_pill()))
                    .child(self.render_run_actions(run, cx)),
            )
            .child(meta)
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
    /// flow-scoped flow editor opened from a flow card or the Run rail's
    /// Template action. The flow view draws its own page header and strip; the
    /// editor gets the one page head — `Back to <repo>`, the flow's name and
    /// `N steps · M gates · revision R` — here, so the editor's own chrome
    /// never opens a second page title.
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
            let station_path = self
                .snapshot
                .repo(&repo)
                .map(|view| view.root.clone().unwrap_or_else(|| view.path.clone()))
                .unwrap_or_else(|| repo.clone());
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
            // The Back line already names the repository, so the meta line
            // carries only what the page adds to it. The revision is the one
            // the flow's file records; when it could not be read there is no
            // number, and a guess of 0 would be a revision the file does not
            // hold.
            let mut meta = format!("{} · {}", plural(steps, "step"), plural(gates, "gate"));
            if let Some(revision) = flow.as_ref().and_then(|flow| flow.revision) {
                meta = format!("{meta} · revision {revision}");
            }
            let back_label = format!("Back to {repo_name}");
            let back = div()
                .id("flow-repo-back")
                .debug_selector(|| "flow-repo-back".into())
                .a11y_button(back_label.clone())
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
                .child(div().child(back_label));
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
                            crate::ui::repos::open_station_repo(&station_path);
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
                            .id("flow-repo-meta")
                            .debug_selector(|| "flow-repo-path".into())
                            .role(gpui::Role::Status)
                            .aria_label(meta.clone())
                            .test_support()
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

/// The run head's timing block: the wall-clock total, its start/now line, the
/// recorded phase bar and the freshness fact that used to sit in the facts
/// row.
fn run_timing_block(timing: &RunTiming, updated: &str) -> AnyElement {
    let bar_width = theme::scaled(330.);
    let total_phase_ms = timing
        .phases
        .iter()
        .map(|phase| phase.ms)
        .fold(0u64, u64::saturating_add);
    let mut bar = div()
        .id("flow-run-timing-bar")
        .debug_selector(|| "flow-run-timing-bar".into())
        .flex()
        .items_center()
        .gap(px(1.))
        .w(px(bar_width))
        .h(px(theme::scaled(4.)))
        .mt(px(theme::scaled(7.)))
        .rounded(px(theme::scaled(2.)))
        .overflow_hidden()
        .bg(theme::hairline());
    if total_phase_ms > 0 {
        let gaps = timing.phases.len().saturating_sub(1) as f32;
        let available = (bar_width - gaps).max(1.);
        for phase in &timing.phases {
            let width = (available * (phase.ms as f32 / total_phase_ms as f32)).max(2.);
            bar = bar.child(
                div()
                    .h_full()
                    .w(px(width))
                    .bg(timing_phase_color(&phase.name)),
            );
        }
    }
    let total = timing.total_words();
    div()
        .id("flow-run-timing")
        .debug_selector(|| "flow-run-timing".into())
        .role(gpui::Role::Status)
        .aria_label(timing.aria_label())
        .test_support()
        .flex()
        .flex_shrink_0()
        .flex_col()
        .items_end()
        .w(px(bar_width))
        .mt(px(theme::scaled(7.)))
        .child(
            div()
                .flex()
                .items_baseline()
                .justify_end()
                .gap(px(theme::scaled(8.)))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(theme::scaled(6.)))
                        .child(
                            div()
                                .w(px(6.))
                                .h(px(6.))
                                .rounded_full()
                                .when(timing.live, |dot| dot.bg(theme::BEHIND))
                                .when(!timing.live, |dot| dot.bg(theme::text_muted())),
                        )
                        .child(
                            div()
                                .font_weight(FontWeight::MEDIUM)
                                .text_size(px(theme::font_micro()))
                                .text_color(theme::text_muted())
                                .child("TOTAL"),
                        ),
                )
                .child(
                    div()
                        .id("flow-run-total")
                        .debug_selector(|| "flow-run-total".into())
                        .test_support()
                        .whitespace_nowrap()
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_size(px(theme::font_list_title()))
                        .line_height(relative(1.3))
                        .text_color(theme::text())
                        .child(total),
                ),
        )
        .child(
            div()
                .id("flow-run-span")
                .debug_selector(|| "flow-run-span".into())
                .test_support()
                .mt(px(theme::scaled(3.)))
                .whitespace_nowrap()
                .text_size(px(theme::font_micro()))
                .text_color(theme::text_dim())
                .child(timing.span_words()),
        )
        .child(bar)
        .child(
            div()
                .id("flow-run-timing-updated")
                .debug_selector(|| "flow-run-timing-updated".into())
                .test_support()
                .mt(px(theme::scaled(5.)))
                .whitespace_nowrap()
                .text_size(px(theme::font_micro()))
                .text_color(theme::text_muted())
                .child(updated.to_owned()),
        )
        .into_any_element()
}

/// The phase bar's steel family, derived from the live palette so a Copper
/// window keeps its warm accent and a Gray one its muted steel.
fn timing_phase_color(name: &str) -> gpui::Rgba {
    match name {
        "Plan" => theme::mix(theme::panel(), theme::accent(), 0.32),
        "Build" => theme::mix(theme::panel(), theme::accent(), 0.55),
        "Verify" => theme::accent_ink(),
        "Merge" => theme::mix(theme::panel(), theme::accent(), 0.72),
        "Close" => theme::mix(theme::panel(), theme::accent(), 0.18),
        _ => theme::accent(),
    }
}

/// The quiet pill that says an open run is archived. The ordinary board and
/// counts leave it out, so the head has to say why its menu offers Restore.
fn archived_pill() -> AnyElement {
    div()
        .id("flow-run-archived")
        .debug_selector(|| "flow-run-archived".into())
        .role(gpui::Role::Status)
        .aria_label("Archived run")
        .test_support()
        .flex_shrink_0()
        .flex()
        .items_center()
        .gap(px(5.))
        .h(px(theme::scaled(theme::PILL_HEIGHT)))
        .px(px(8.))
        .rounded_full()
        .bg(theme::raised())
        .text_size(px(theme::font_meta()))
        .font_weight(FontWeight::MEDIUM)
        .text_color(theme::text_dim())
        .child(icon(
            "icons/icon-box.svg",
            px(theme::icon_tiny()),
            theme::text_muted(),
        ))
        .child("Archived")
        .into_any_element()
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
            } else {
                match run.status {
                    // One terminal vocabulary across Run body, Changes bar and
                    // this pill: Done and Merged landed; Abandoned is closed.
                    RunState::Done => "landed".to_owned(),
                    RunState::Abandoned => "closed".to_owned(),
                    RunState::Paused => run.status.as_str().to_owned(),
                    _ => run.column.state_word().to_owned(),
                }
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
        .rounded_full()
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
        .on_key_down(
            cx.listener(move |this, event: &gpui::KeyDownEvent, window, cx| {
                if matches!(event.keystroke.key.as_str(), "enter" | "space" | " ") {
                    this.open_run_tab(tab, window, cx);
                    cx.stop_propagation();
                }
            }),
        )
        .into_any_element()
}
