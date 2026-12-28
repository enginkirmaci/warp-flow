//! Read-only preflight: the engine doctor's collected findings drawn for a
//! person, on the New run page and above Start/Resume/Retry on the Run screen.
//!
//! Both surfaces read the same [`warp_flow_core::doctor::DoctorReport`] the CLI
//! prints: a blocking error, an advisory warning, each with the reason and a
//! concrete fix. Nothing here starts a host or writes a file, and a cached
//! report keeps a frame from running git again on every paint.
//!
//! The findings a surface already states itself are skipped: the New run page
//! has its own flow and placeholder callouts, so its preflight adds what that
//! section does not say (branch, dirty tree, `.scratch`, toolchain, lock, the
//! flow's agent policy). The Run screen shows the whole report.

use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use gpui::prelude::*;
use gpui::{AnyElement, IntoElement, Role, SharedString, div, px, relative};
use gpui_kit::TestSupportExt as _;
use warp_flow_core::doctor::{Diagnostic, DoctorReport, Severity};
use warpui_kit_core::icon;

use crate::host::Phase;
use crate::store::RunState;
use crate::theme;

/// The most finding rows one band draws before the remainder is one line.
/// Errors are ordered before warnings by the doctor, so the cap never hides a
/// blocking finding behind an advisory.
pub(crate) const MAX_ROWS: usize = 7;

/// How often a shown preflight recomputes while the surface stays open: a
/// checkout can change under a screen that has not moved.
const RECOMPUTE_SECONDS: u64 = 10;

/// Doctor codes the New run page already states in its own flow and
/// placeholder section; the page's preflight skips them so the same sentence
/// is not drawn twice.
pub(crate) const NEW_RUN_SKIP: &[&str] = &[
    "flow-set",
    "flow-broken",
    "flow-missing",
    "flow-ambiguous",
    "flow-unknown",
    "flow-unresolved",
    "flow-parse",
    "flow-pin-mismatch",
    "flow-unreadable",
    "replace-placeholder",
    "no-enabled-step",
    // The page's own checkout banner names the dirty tree and its consequence;
    // the preflight adds the checks the page does not already state.
    "dirty-tree",
];

/// A coarse clock so an open surface notices a checkout that changed under it
/// without running git on every frame.
fn time_bucket() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|elapsed| elapsed.as_secs() / RECOMPUTE_SECONDS)
        .unwrap_or(0)
}

/// The run screen's preflight cache key: the run's own visible facts plus the
/// repository facts the report reads. It moves when the record, the host
/// phase, the repository's dirty state or its live driver moves.
#[derive(Clone, PartialEq, Eq)]
pub(crate) struct RunPreflightKey {
    pub issue: PathBuf,
    pub scan_stamp: u64,
    pub status: RunState,
    pub attempts: usize,
    pub workflow: String,
    pub held: bool,
    pub waiting: bool,
    pub question: Option<PathBuf>,
    pub phase: Option<Phase>,
    pub repo_dirty: bool,
    pub repo_driver: Option<String>,
    pub bucket: u64,
}

/// One cached [`DoctorReport`] per key, held in the run screen's state so
/// leaving the run clears it with the rest.
#[derive(Default)]
pub(crate) struct PreflightCache {
    cached: RefCell<Option<(RunPreflightKey, DoctorReport)>>,
}

impl PreflightCache {
    /// Return the report for `key`, computing it once when the key moved.
    pub(crate) fn report(
        &self,
        key: RunPreflightKey,
        compute: impl FnOnce() -> DoctorReport,
    ) -> DoctorReport {
        if let Some((cached_key, cached)) = self.cached.borrow().as_ref()
            && *cached_key == key
        {
            return cached.clone();
        }
        let report = compute();
        *self.cached.borrow_mut() = Some((key, report.clone()));
        report
    }
}

/// One scanned flow's identity in the New run preflight key: id, revision,
/// validity and problem.
pub(crate) type FlowSignature = (Option<String>, Option<u32>, bool, Option<String>);

/// The New run page's cache key: the repository, the flow it would pin, the
/// scanned dirty/driver facts and the flow set's identities.
#[derive(Clone, PartialEq, Eq)]
pub(crate) struct NewRunPreflightKey {
    pub repo: PathBuf,
    pub flow: Option<String>,
    pub dirty: bool,
    pub driver: Option<String>,
    /// Per scanned flow: a broken or re-saved flow moves the key without
    /// hashing the whole graph.
    pub flows: Vec<FlowSignature>,
    pub bucket: u64,
}

/// The Run screen's doctor report for `issue`, built through the run's cache.
pub(crate) fn run_preflight_key(
    run: &crate::store::Run,
    phase: Option<Phase>,
    repo_dirty: bool,
    repo_driver: Option<String>,
) -> RunPreflightKey {
    RunPreflightKey {
        issue: run.dir.clone(),
        scan_stamp: run.scan_stamp,
        status: run.status,
        attempts: run.attempts,
        workflow: run.workflow.clone(),
        held: run.held_result,
        waiting: run.waiting_for_door,
        question: run.question.as_ref().map(|question| question.path.clone()),
        phase,
        repo_dirty,
        repo_driver,
        bucket: time_bucket(),
    }
}

/// The New run page's doctor report for `repo` with an explicit flow, built
/// through the page's cache. `resolve_flow` returns the flow id the page would
/// pin right now.
pub(crate) fn new_run_preflight_key(
    repo: &Path,
    flow: Option<String>,
    dirty: bool,
    driver: Option<String>,
    flows: Vec<FlowSignature>,
) -> NewRunPreflightKey {
    NewRunPreflightKey {
        repo: repo.to_path_buf(),
        flow,
        dirty,
        driver,
        flows,
        bucket: time_bucket(),
    }
}

/// The preflight band, or `None` when the report holds nothing to say beyond
/// the codes `skip` names.
pub(crate) fn render_band(
    report: &DoctorReport,
    selector: &'static str,
    title: &str,
    skip: &[&str],
) -> Option<AnyElement> {
    let shown: Vec<&Diagnostic> = report
        .findings
        .iter()
        .filter(|finding| finding.severity != Severity::Info && !skip.contains(&finding.code))
        .collect();
    if shown.is_empty() {
        return None;
    }
    let errors = shown
        .iter()
        .filter(|finding| finding.severity == Severity::Error)
        .count();
    let warnings = shown.len() - errors;
    let mut counts: Vec<String> = Vec::new();
    if errors > 0 {
        counts.push(format!("{errors} blocking"));
    }
    if warnings > 0 {
        counts.push(format!(
            "{warnings} warning{}",
            if warnings == 1 { "" } else { "s" }
        ));
    }
    let header = format!("{title}: {}", counts.join(" · "));
    let spoken = spoken_report(&header, &shown);

    let mut panel = div()
        .id(SharedString::from(selector))
        .debug_selector(move || selector.to_owned())
        .role(Role::Status)
        .aria_label(spoken)
        .test_support()
        .flex()
        .flex_col()
        .gap(px(6.))
        .w_full()
        .min_w_0()
        .rounded(px(8.))
        .border_1()
        .border_color(if errors > 0 {
            theme::DANGER
        } else {
            theme::hairline()
        })
        .bg(theme::well())
        .px(px(12.))
        .py(px(10.));
    panel = panel.child(
        div()
            .flex()
            .items_center()
            .gap(px(6.))
            .child(icon(
                "icons/icon-info.svg",
                px(theme::icon_tiny()),
                if errors > 0 {
                    theme::DANGER
                } else {
                    theme::WARN
                },
            ))
            .child(
                div()
                    .text_size(px(theme::font_meta()))
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .text_color(theme::text())
                    .child(header),
            ),
    );
    for (index, finding) in shown.iter().take(MAX_ROWS).enumerate() {
        let row_selector = format!("{selector}-{index}");
        let color = severity_color(finding.severity);
        panel = panel.child(
            div()
                .id(SharedString::from(row_selector.clone()))
                .debug_selector(move || row_selector.clone())
                .role(Role::Status)
                .aria_label(format!(
                    "{}: {} Fix: {}",
                    severity_word(finding.severity),
                    finding.message,
                    finding.fix
                ))
                .test_support()
                .flex()
                .items_start()
                .gap(px(8.))
                .w_full()
                .min_w_0()
                .child(
                    div()
                        .flex_shrink_0()
                        .w(px(theme::scaled(56.)))
                        .text_size(px(theme::font_micro()))
                        .font_weight(gpui::FontWeight::SEMIBOLD)
                        .text_color(color)
                        .child(severity_word(finding.severity)),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .flex()
                        .flex_col()
                        .gap(px(2.))
                        .child(
                            div()
                                .whitespace_normal()
                                .text_size(px(theme::font_sub()))
                                .line_height(relative(1.4))
                                .text_color(theme::text_dim())
                                .child(finding.message.clone()),
                        )
                        .child(
                            div()
                                .whitespace_normal()
                                .text_size(px(theme::font_meta()))
                                .line_height(relative(1.4))
                                .text_color(theme::text_muted())
                                .child(format!("Fix: {}", finding.fix)),
                        ),
                ),
        );
    }
    if shown.len() > MAX_ROWS {
        panel = panel.child(
            div()
                .text_size(px(theme::font_meta()))
                .text_color(theme::text_muted())
                .child(format!(
                    "+{} more — run `warp-flow-cli doctor` for the full list.",
                    shown.len() - MAX_ROWS
                )),
        );
    }
    Some(panel.into_any_element())
}

/// The engine's refusal, with the doctor's blocking findings' fixes appended
/// when the engine's own sentence does not already carry them. Read-only: it
/// never retries the action.
pub(crate) fn error_with_fixes(issue: &Path, error: String) -> String {
    let report = warp_flow_core::doctor::doctor(issue);
    append_fixes(error, &report)
}

fn append_fixes(error: String, report: &DoctorReport) -> String {
    let mut text = error.trim().to_owned();
    for finding in report
        .findings
        .iter()
        .filter(|finding| finding.severity == Severity::Error)
        .take(2)
    {
        if text.contains(finding.message.trim()) || text.contains(finding.fix.trim()) {
            continue;
        }
        if !text.is_empty() {
            text.push_str(" · ");
        }
        text.push_str(&format!(
            "{} — fix: {}",
            finding.message.trim(),
            finding.fix.trim()
        ));
    }
    text
}

fn spoken_report(header: &str, shown: &[&Diagnostic]) -> String {
    let mut text = header.to_owned();
    for finding in shown.iter().take(MAX_ROWS) {
        text.push_str(&format!(
            ". {}: {}. Fix: {}",
            severity_word(finding.severity),
            finding.message.trim_end_matches('.'),
            finding.fix.trim()
        ));
    }
    text
}

fn severity_word(severity: Severity) -> &'static str {
    match severity {
        Severity::Error => "Error",
        Severity::Warning => "Warning",
        Severity::Info => "Note",
    }
}

fn severity_color(severity: Severity) -> gpui::Rgba {
    match severity {
        Severity::Error => theme::DANGER,
        Severity::Warning => theme::WARN,
        Severity::Info => theme::text_muted(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn report(findings: Vec<Diagnostic>) -> DoctorReport {
        DoctorReport {
            root: PathBuf::from("/tmp/repo"),
            issue: None,
            branch: Some("main".to_owned()),
            detached: false,
            flow: None,
            flow_revision: None,
            flow_path: None,
            findings,
        }
    }

    #[test]
    fn a_report_with_only_skipped_findings_renders_nothing() {
        let report = report(vec![Diagnostic::error(
            "flow-broken",
            "x",
            "broken flow",
            "fix the flow",
        )]);
        assert!(
            render_band(&report, "flow-new-run-preflight", "Preflight", NEW_RUN_SKIP).is_none()
        );
        assert!(render_band(&report, "flow-run-preflight", "Preflight", &[]).is_some());
    }

    #[test]
    fn info_findings_are_not_drawn_as_errors_or_warnings() {
        let report = report(vec![Diagnostic {
            code: "note",
            severity: Severity::Info,
            subject: "x".into(),
            message: "just a note".into(),
            fix: "nothing".into(),
        }]);
        assert!(render_band(&report, "flow-run-preflight", "Preflight", &[]).is_none());
    }

    #[test]
    fn fixes_are_appended_once_and_only_when_the_error_does_not_say_them() {
        let report = report(vec![Diagnostic::error(
            "branch-not-main",
            "HEAD",
            "the repository checkout is on branch `feature`, not `main`",
            "switch to main: git switch main",
        )]);
        let with = append_fixes("the run refused".to_owned(), &report);
        assert!(with.contains("git switch main"), "{with}");
        let already = append_fixes(
            "the repository checkout is on branch `feature`, not `main`".to_owned(),
            &report,
        );
        assert_eq!(
            already, "the repository checkout is on branch `feature`, not `main`",
            "the engine's own sentence is not repeated"
        );
    }
}
