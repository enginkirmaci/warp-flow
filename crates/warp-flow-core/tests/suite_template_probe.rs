//! The suite's own template is a graph the engine will actually run.
//!
//! The suite repository carries `.flow/workflow.toml` too, and a run started
//! from it is driven by the same engine: a template that parses but fails
//! `validate` fails a real run rather than a build. Nothing else in the tree
//! reads that file, which is how it sat at revision 1 after the shipped
//! template had moved on twice.
//!
//! This app's own CI checks out only this repository, so the suite's checkout
//! is usually absent there and every test below returns early. Locally the two
//! checkouts are siblings, so `../../../warp-suite/.flow/workflow.toml` is the
//! ordinary path; a run from inside the suite checkout resolves the same file
//! through the `apps/warp-flow` link. A test that skipped where the file is
//! present would be worse than no test, so the skip is keyed on the file, not
//! on the environment — and the file is looked for at every place it is known
//! to live, not at one guess.

use std::path::PathBuf;

use warp_flow_core::graph::{StepKind, Trigger, Workflow};

fn suite_template() -> Option<Workflow> {
    // `CARGO_MANIFEST_DIR` is `crates/warp-flow-core`: two levels up is the
    // app's checkout, and the suite is a sibling of that.
    let app_root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..");
    let candidates = [
        // Locally the two checkouts are siblings.
        app_root.join("../warp-suite/.flow/workflow.toml"),
        // Running from inside the suite checkout, `apps/warp-flow` is a link,
        // so the suite root is two levels above the app root.
        app_root.join("../../.flow/workflow.toml"),
        // A resolved link points at the sibling checkout instead.
        app_root.join("../../warp-suite/.flow/workflow.toml"),
    ];
    let Some(path) = candidates.iter().find(|path| path.is_file()) else {
        return None;
    };
    Some(Workflow::read(path).expect("the suite's own template parses"))
}

#[test]
fn the_suites_own_template_validates() {
    let Some(graph) = suite_template() else {
        eprintln!("skipped: no suite checkout beside this one");
        return;
    };
    graph
        .validate()
        .expect("the template is a graph a run accepts");
    // A template read but stale would pass every check below while describing
    // a run this engine no longer has: the cleanup chain is the one that moved
    // most recently, so it is the marker the read actually landed.
    assert!(
        graph.step("approve-result").is_some(),
        "the suite template was read, so it carries the result approval"
    );
}

#[test]
fn the_suites_own_template_ships_the_skills_it_names() {
    let Some(graph) = suite_template() else {
        return;
    };
    for step in graph.enabled_steps() {
        if step.kind != StepKind::Harness {
            continue;
        }
        let skill = step.skill.as_deref().expect("a harness step names a skill");
        assert!(
            warp_flow_core::skill::document(skill).is_some(),
            "step `{}` names the skill `{skill}`, which this build does not ship",
            step.id
        );
    }
}

#[test]
fn the_suites_own_template_names_a_gate_fixer() {
    // ADR-0024: a per-task gate re-runs on the rebased branch, so a failure is
    // a branch that has to change. Without a named fixer the merge can only
    // retry the same tree until its budget is gone.
    let Some(graph) = suite_template() else {
        return;
    };
    let merge = graph.step("merge").expect("merge is in the template");
    let target = merge
        .on_gate_failed
        .as_deref()
        .expect("a failed merge gate has a step to repair it");
    let fixer = graph
        .step(target)
        .unwrap_or_else(|| panic!("the named fixer `{target}` is in the graph"));
    assert_eq!(fixer.kind, StepKind::Harness);
    assert!(fixer.per_task, "the fixer repairs one task's branch");
    assert!(
        graph
            .dependencies(fixer)
            .iter()
            .any(|dependency| dependency == "merge"),
        "the fixer waits for the merge, so it never gets ordinary work"
    );
}

#[test]
fn the_suites_own_template_reads_the_report_before_the_cleanup() {
    // ADR-0021 as amended: the report is written while each landed task's
    // branch still exists, a person decides on it, and the cleanup removes the
    // branches afterwards. Naming the merge instead of the approval would
    // delete the evidence before anyone read the report.
    let Some(graph) = suite_template() else {
        return;
    };
    let approve = graph
        .step("approve-result")
        .expect("the result approval is in the template");
    let cleanup = graph.step("cleanup").expect("cleanup is in the template");
    assert!(
        graph
            .dependencies(cleanup)
            .iter()
            .any(|dependency| *dependency == approve.id),
        "the cleanup names the approval, so it cannot run before a person read the report"
    );
    assert_eq!(approve.kind, StepKind::Question);
    assert!(
        graph
            .dependencies(approve)
            .iter()
            .any(|dependency| dependency == "summary"),
        "the approval names the report it approves"
    );
}

#[test]
fn the_suites_own_template_takes_a_rejection_back_to_the_plan() {
    let Some(graph) = suite_template() else {
        return;
    };
    let approve = graph
        .step("approve-plan")
        .expect("approve-plan is in the template");
    let edge = approve
        .edges
        .iter()
        .find(|edge| edge.when == Trigger::AnswerNo)
        .expect("a rejection has somewhere to go");
    assert_eq!(
        graph.edge_target(edge).map(|step| step.id.as_str()),
        Some("analyze")
    );
    assert!(edge.budget() >= 1);
}
