//! Headless probes for the persistent waiting question and the Open brief
//! dialog: one card above every selected-step detail, the radio/Answer
//! semantics of the two shipped gates and a custom approval, the literal
//! yes/no answer contract, host errors and duplicate submits, and the
//! read-only brief's real files, history and Documents hand-off.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Mutex, MutexGuard};
use std::time::Duration;

use gpui::{
    Bounds, Modifiers, Pixels, Point, Role, TestAppContext, VisualTestContext, WindowHandle, px,
    size,
};
use gpui_kit::test::TestQueryExt as _;
use gpui_kit::test::TestWindowExt as _;
use warp_flow::app::Launch;
use warp_flow::store;
use warp_flow::theme;
use warp_flow::ui::screens::Screen;
use warp_flow::ui::window::FlowApp;

/// `HOME` is process-global and the settings document resolves from it, so the
/// scenarios take turns on one lock.
static HOME_LOCK: Mutex<()> = Mutex::new(());

fn hold_home() -> MutexGuard<'static, ()> {
    HOME_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

fn scratch_home(name: &str) -> PathBuf {
    let home = std::env::temp_dir().join(format!(
        "warpflow-question-probe-{name}-{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&home);
    std::fs::create_dir_all(&home).expect("scratch home");
    // SAFETY: every probe holds HOME_LOCK for its whole scenario.
    unsafe { std::env::set_var("HOME", &home) };
    home
}

fn cleanup(home: PathBuf) {
    let _ = std::fs::remove_dir_all(home);
}

fn seed_repo(home: &Path) -> PathBuf {
    let repo = home.join("repo-a");
    std::fs::create_dir_all(repo.join(".scratch")).expect("repository folder");
    repo
}

fn issue_dir(repo: &Path, id: &str) -> PathBuf {
    let dir = repo.join(".scratch").join(id);
    std::fs::create_dir_all(&dir).expect("issue folder");
    dir
}

fn seed_spec(repo: &Path, id: &str, title: &str, body: &str) {
    let dir = issue_dir(repo, id);
    std::fs::write(
        dir.join("spec.md"),
        format!("---\nstatus: ready-for-agent\n---\n\n# {title}\n\n{body}\n"),
    )
    .expect("spec.md");
}

fn seed_run(
    repo: &Path,
    id: &str,
    status: &str,
    step: &str,
    rows: &[(&str, &str, u32, &str, &str)],
) {
    let dir = issue_dir(repo, id);
    let mut body = format!(
        "# Run: implement\n\n**Issue:** `{id}`\n\n**Workflow:** `implement` revision 3\n\n\
         ## Log\n\n| Step | Task | Attempt | Outcome | At |\n\
         | --- | --- | --- | --- | --- |\n"
    );
    for (row_step, task, attempt, outcome, at) in rows {
        body.push_str(&format!(
            "| {row_step} | {task} | {attempt} | {outcome} | {at} |\n"
        ));
    }
    std::fs::write(
        dir.join("run.md"),
        format!(
            "---\nissue: {id}\nworkflow: implement\nrevision: 3\nstep: {step}\n\
             status: {status}\nstarted: 2026-11-21T11:00:00Z\nupdated: 2026-11-21T12:00:00Z\n---\n{body}"
        ),
    )
    .expect("run.md");
}

fn seed_workflow(repo: &Path, id: &str, steps: &str) {
    let dir = issue_dir(repo, id);
    std::fs::write(
        warp_flow_core::layout::pinned_workflow(&dir),
        format!("schema = 3\nname = \"implement\"\nrevision = 3\n\n{steps}"),
    )
    .expect("workflow.toml");
}

fn seed_question(
    repo: &Path,
    id: &str,
    number: u32,
    kind: &str,
    options: &str,
    asked_by: &str,
    title: &str,
) {
    let dir = issue_dir(repo, id).join("questions");
    std::fs::create_dir_all(&dir).expect("questions folder");
    std::fs::write(
        dir.join(format!("{number:02}.md")),
        format!(
            "---\nkind: {kind}\noptions: {options}\nasked_by: {asked_by}\nstate: open\n---\n\n\
             # {title}\n\nPick the one that keeps the probe honest.\n"
        ),
    )
    .expect("question file");
}

/// A waiting typed question step (`ask = "select" | "multi" | "text"`) with its
/// real open question file, workflow pin, run record and spec, so a probe drives
/// the actual card against the actual store for that shape.
///
/// Returns the repository path and the question file the person answers.
fn seed_typed_question(
    home: &Path,
    ask: &str,
    options: &[&str],
    title: &str,
) -> (PathBuf, PathBuf) {
    let repo = seed_repo(home);
    let id = "run-typed";
    seed_spec(&repo, id, title, "Body.");
    let options_toml = if options.is_empty() {
        String::new()
    } else {
        format!(
            "options = [{}]\n",
            options
                .iter()
                .map(|option| format!("{option:?}"))
                .collect::<Vec<_>>()
                .join(", ")
        )
    };
    let step =
        format!("[[step]]\nid = \"choose\"\nkind = \"question\"\nask = \"{ask}\"\n{options_toml}");
    seed_workflow(&repo, id, &step);
    seed_run(
        &repo,
        id,
        "waiting",
        "choose",
        &[("choose", "-", 1, "waiting", "2026-11-21T12:00:00Z")],
    );
    let dir = issue_dir(&repo, id).join("questions");
    fs::create_dir_all(&dir).expect("questions folder");
    let options_front = if options.is_empty() {
        String::new()
    } else {
        format!("options: {}\n", options.join(", "))
    };
    let question = dir.join("01.md");
    fs::write(
        &question,
        format!(
            "---\nkind: {ask}\n{options_front}asked_by: choose\nstate: open\n---\n\n\
             # Question 01: {title}\n\nPick what keeps the probe honest.\n"
        ),
    )
    .expect("question file");
    (repo, question)
}

fn seed_task(repo: &Path, id: &str, number: u32, title: &str, status: &str, branch: Option<&str>) {
    let dir = issue_dir(repo, id).join("issues");
    std::fs::create_dir_all(&dir).expect("issues folder");
    let branch = branch
        .map(|branch| format!("**Branch:** {branch}\n"))
        .unwrap_or_default();
    std::fs::write(
        dir.join(format!("{number:02}-task.md")),
        format!(
            "# {number:02}: {title}\n\n\
             **What to build:** one paragraph.\n\
             **Blocked by:** None\n\
             **Status:** {status}\n\
             **Category:** feature\n\
             {branch}\n\
             - [ ] Acceptance criterion\n"
        ),
    )
    .expect("task file");
}

fn run_git(dir: &Path, args: &[&str]) {
    let output = Command::new("git")
        .args(args)
        .current_dir(dir)
        .env("GIT_TERMINAL_PROMPT", "0")
        .output()
        .expect("git runs");
    assert!(
        output.status.success(),
        "git {args:?} in {} failed: {}",
        dir.display(),
        String::from_utf8_lossy(&output.stderr)
    );
}

fn commit_all(repo: &Path, message: &str) {
    run_git(repo, &["add", "-A"]);
    run_git(repo, &["commit", "--quiet", "-m", message]);
}

/// A waiting plan gate with the real planning documents and a custom
/// `plan.md` the produced-document reader keeps.
fn seed_plan_repo(home: &Path) -> PathBuf {
    let repo = seed_repo(home);
    seed_spec(
        &repo,
        "run-plan",
        "Planned run",
        "Real planning evidence lives in this spec.",
    );
    let issue = issue_dir(&repo, "run-plan");
    fs::write(
        issue.join("tasks.md"),
        "# Tasks\n\n## Task 01: Keep the rail\n\nThe task breakdown.\n",
    )
    .expect("tasks.md");
    fs::write(
        issue.join("plan.md"),
        "# Plan\n\nA plan document produced by the planning step.\n",
    )
    .expect("plan.md");
    seed_workflow(
        &repo,
        "run-plan",
        "[[step]]\nid = \"analyze\"\nkind = \"harness\"\nskill = \"analyze\"\n\
         produces = \"spec.md\"\n\n\
         [[step]]\nid = \"approve-plan\"\nkind = \"question\"\n\n\
         [[step.edges]]\nto = \"analyze\"\nwhen = \"answer_no\"\nmax = 2\n\n\
         [[step]]\nid = \"code\"\nkind = \"harness\"\nskill = \"code\"\nper_task = true\n\
         depends_on = [\"approve-plan\"]\n",
    );
    seed_run(
        &repo,
        "run-plan",
        "waiting",
        "approve-plan",
        &[
            ("analyze", "-", 1, "done", "2026-11-21T12:00:00Z"),
            ("approve-plan", "-", 1, "waiting", "2026-11-21T12:02:00Z"),
        ],
    );
    seed_question(
        &repo,
        "run-plan",
        1,
        "approve",
        "yes, no",
        "approve-plan",
        "Question 01: Approve the plan?",
    );
    seed_task(
        &repo,
        "run-plan",
        1,
        "Keep the rail",
        "ready-for-agent",
        None,
    );
    repo
}

/// A waiting result gate over a real git repository whose task branch changes
/// `src/lib.rs` and whose closing report is `summary.md`.
fn seed_result_repo(home: &Path) -> PathBuf {
    let repo = seed_repo(home);
    std::fs::create_dir_all(repo.join("src")).expect("source folder");
    run_git(&repo, &["init", "--initial-branch=main", "--quiet"]);
    run_git(&repo, &["config", "user.email", "probe@example.com"]);
    run_git(&repo, &["config", "user.name", "UI Probe"]);
    run_git(&repo, &["config", "commit.gpgsign", "false"]);
    fs::write(repo.join("src/lib.rs"), "alpha\n").expect("main's file");

    seed_spec(&repo, "run-result", "Result run", "Body.");
    let issue = issue_dir(&repo, "run-result");
    fs::write(
        issue.join("summary.md"),
        "# Summary\n\nReal closing report evidence: the work landed.\n",
    )
    .expect("summary.md");
    seed_workflow(
        &repo,
        "run-result",
        "[[step]]\nid = \"summary\"\nkind = \"harness\"\nskill = \"summary\"\n\
         produces = \"summary.md\"\n\n\
         [[step]]\nid = \"approve-result\"\nkind = \"question\"\n\n\
         [[step]]\nid = \"cleanup\"\nkind = \"cleanup\"\ndepends_on = [\"approve-result\"]\n",
    );
    seed_run(
        &repo,
        "run-result",
        "waiting",
        "approve-result",
        &[
            ("summary", "-", 1, "done", "2026-11-21T12:00:00Z"),
            ("approve-result", "-", 1, "waiting", "2026-11-21T12:02:00Z"),
        ],
    );
    seed_question(
        &repo,
        "run-result",
        1,
        "approve",
        "yes, no",
        "approve-result",
        "Question 01: Approve the result?",
    );
    seed_task(
        &repo,
        "run-result",
        1,
        "The task",
        "resolved",
        Some("agent/01-demo"),
    );
    commit_all(&repo, "seed the result run");

    run_git(&repo, &["checkout", "-b", "agent/01-demo"]);
    fs::write(repo.join("src/lib.rs"), "alpha\nbeta\n").expect("branch change");
    commit_all(&repo, "the task branch's work");
    run_git(&repo, &["checkout", "main"]);
    repo
}

/// A custom approval whose graph gives both sides a real consequence: `no`
/// takes the edge back to `draft`, `yes` advances to `build`.
fn seed_custom_approval_repo(home: &Path) -> PathBuf {
    let repo = seed_repo(home);
    seed_spec(&repo, "run-ship", "A custom approval", "Body.");
    seed_workflow(
        &repo,
        "run-ship",
        "[[step]]\nid = \"draft\"\nkind = \"harness\"\nskill = \"analyze\"\n\n\
         [[step]]\nid = \"sign-off\"\nkind = \"question\"\n\n\
         [[step.edges]]\nto = \"draft\"\nwhen = \"answer_no\"\nmax = 2\n\n\
         [[step]]\nid = \"build\"\nkind = \"harness\"\nskill = \"code\"\n\
         depends_on = [\"sign-off\"]\n",
    );
    seed_run(
        &repo,
        "run-ship",
        "waiting",
        "sign-off",
        &[
            ("draft", "-", 1, "done", "2026-11-21T12:00:00Z"),
            ("sign-off", "-", 1, "waiting", "2026-11-21T12:02:00Z"),
        ],
    );
    seed_question(
        &repo,
        "run-ship",
        1,
        "approve",
        "yes, no",
        "sign-off",
        "Question 01: Ship this step?",
    );
    repo
}

fn open_app(
    cx: &mut TestAppContext,
    repos: Vec<PathBuf>,
) -> (WindowHandle<FlowApp>, gpui::Entity<FlowApp>) {
    let mut page = None;
    let handle = cx.open_window(size(px(1500.), px(1000.)), |window, cx| {
        let app = FlowApp::new(Launch { repos }, window, cx);
        page = Some(cx.entity());
        app
    });
    let page = page.expect("the window entity exists");
    cx.update(|app| {
        page.update(app, |page, cx| {
            page.set_filter_for_probe(store::RunFilter::All, cx);
        });
    });
    (handle, page)
}

fn settle(cx: &mut VisualTestContext) {
    for _ in 0..4 {
        cx.run_until_parked();
        cx.update(|window, cx| drop(window.draw(cx)));
    }
}

fn advance_scan(cx: &mut VisualTestContext) {
    cx.executor()
        .advance_clock(store::POLL_INTERVAL + Duration::from_millis(1));
    settle(cx);
}

fn selector(selector: &str) -> &'static str {
    Box::leak(selector.to_string().into_boxed_str())
}

fn bounds(cx: &mut VisualTestContext, name: &str) -> Bounds<Pixels> {
    cx.debug_bounds(selector(name))
        .unwrap_or_else(|| panic!("{name} is missing from the frame"))
}

fn click(cx: &mut VisualTestContext, name: &str) {
    let bounds = bounds(cx, name);
    let center = Point {
        x: bounds.origin.x + bounds.size.width / 2.,
        y: bounds.origin.y + bounds.size.height / 2.,
    };
    cx.simulate_click(center, Modifiers::default());
    settle(cx);
}

/// Press one key as a real keyboard sends it: navigation keys are complete on
/// key down, while a button activation (Space/Enter) is completed by the
/// matching key up.
fn press_key(cx: &mut VisualTestContext, key: &str) {
    cx.simulate_keystrokes(key);
    match key {
        "space" => cx.simulate_event(gpui::KeyUpEvent {
            keystroke: gpui::Keystroke::parse("space").expect("the key parses"),
        }),
        "enter" => cx.simulate_event(gpui::KeyUpEvent {
            keystroke: gpui::Keystroke::parse("enter").expect("the key parses"),
        }),
        _ => {}
    }
    settle(cx);
}

fn labels(cx: &mut VisualTestContext) -> Vec<String> {
    cx.update(|window, _| {
        window
            .elements()
            .into_iter()
            .filter_map(|element| element.label().map(str::to_owned))
            .collect()
    })
}

fn has_label(cx: &mut VisualTestContext, label: &str) -> bool {
    cx.update(|window, _| window.try_find_by_label(label).is_some())
}

fn has_label_containing(cx: &mut VisualTestContext, needle: &str) -> bool {
    labels(cx).iter().any(|label| label.contains(needle))
}

fn label_count(cx: &mut VisualTestContext, label: &str) -> usize {
    cx.update(|window, _| window.find_all_by_label(label).len())
}

fn role_of(cx: &mut VisualTestContext, label: &str) -> Option<Role> {
    cx.update(|window, _| window.find_by_label(label).role())
}

fn history_len(cx: &mut VisualTestContext, page: &gpui::Entity<FlowApp>) -> usize {
    page.read_with(cx, |page, _| page.history_len_for_probe())
}

fn screen(cx: &mut VisualTestContext, page: &gpui::Entity<FlowApp>) -> Option<Screen> {
    page.read_with(cx, |page, _| page.screen_for_probe())
}

fn active_document(cx: &mut VisualTestContext, page: &gpui::Entity<FlowApp>) -> Option<String> {
    page.read_with(cx, |page, cx| {
        page.screens_for_probe()
            .documents_for_probe()
            .read(cx)
            .active_document_for_probe()
    })
}

fn wait_for(
    cx: &mut VisualTestContext,
    what: &str,
    mut ready: impl FnMut(&mut VisualTestContext) -> bool,
) {
    for _ in 0..25 {
        settle(cx);
        if ready(cx) {
            return;
        }
    }
    panic!("{what} did not arrive");
}

#[gpui_kit::gpui::test]
fn the_waiting_card_stays_above_the_selected_step_for_every_selection(cx: &mut TestAppContext) {
    let _guard = hold_home();
    let home = scratch_home("persistent");
    cx.update(gpui_kit::init);
    cx.update(theme::apply_kit_theme);
    let repo = seed_plan_repo(&home);

    let (handle, _page) = open_app(cx, vec![repo]);
    let cx = VisualTestContext::from_window(handle.into(), cx).into_mut();
    settle(cx);
    click(cx, "flow-card-repo-a-run-plan");

    assert!(
        cx.debug_bounds("flow-run-question").is_some(),
        "the open question has its persistent card"
    );
    assert_eq!(
        label_count(cx, "Waiting on you"),
        1,
        "exactly one waiting card is drawn"
    );
    assert!(
        has_label(cx, "Question 01: Approve the plan?"),
        "the real question title is on the card"
    );
    assert!(
        has_label(cx, "Approve the plan") && has_label(cx, "Send it back to analyze"),
        "the plan gate offers its two labelled sides"
    );
    assert!(
        has_label(
            cx,
            "The plan is ready. Approve to start coding, or send it back with a prompt."
        ),
        "the plan card explains the choice in one short sentence"
    );
    assert!(
        has_label(cx, "Choose a side"),
        "the primary asks for a side instead of the generic `Answer`"
    );
    assert!(
        has_label(cx, "Open brief"),
        "the plan gate offers its brief"
    );
    assert!(
        has_label(cx, "Specification · spec.md"),
        "the plan gate names its evidence by file: {:?}",
        labels(cx)
    );
    assert!(
        cx.debug_bounds("flow-question-evidence-line-text-0")
            .is_none()
            && cx.debug_bounds("flow-question-brief-doc").is_some(),
        "the plan gate renders its full brief once instead of a preview box: {:?}",
        labels(cx)
    );
    assert!(
        cx.debug_bounds("flow-question-brief").is_some(),
        "the brief header has the single brief opener: {:?}",
        labels(cx)
    );
    assert!(
        has_label_containing(cx, "Sending this rejects the plan."),
        "the plan gate says the typed text sends the plan back: {:?}",
        labels(cx)
    );
    assert!(
        cx.debug_bounds("flow-run-card-abandon").is_some(),
        "Abandon stays on the card"
    );
    assert_eq!(
        role_of(cx, "Approve the plan"),
        Some(Role::RadioButton),
        "a side is a radio choice"
    );

    // The pinned answer bar sits below the scrollable brief context, and the
    // question step's spec is not rendered a second time as a record below it.
    let scroll_bounds = bounds(cx, "flow-run-scroll");
    let bar_bounds = bounds(cx, "flow-question-answer-bar");
    assert!(
        bar_bounds.origin.y >= scroll_bounds.origin.y
            && (bar_bounds.origin.y - (scroll_bounds.origin.y + scroll_bounds.size.height)).abs()
                <= px(2.),
        "the sticky answer bar sits directly below the question scroll viewport"
    );
    for duplicate in ["flow-record-primary", "flow-record-log"] {
        assert!(
            cx.debug_bounds(duplicate).is_none(),
            "{duplicate} is not repeated below the inline brief"
        );
    }
    for old in ["flow-tasks", "flow-run-attempts", "flow-run-sessions"] {
        assert!(
            cx.debug_bounds(old).is_none(),
            "the old global card {old} is gone from the Run tab"
        );
    }

    // Inspecting another step shows its record with a way back to the
    // question rather than stacking the full question card above it.
    click(cx, "flow-rail-step-analyze");
    assert!(cx.debug_bounds("flow-selected-step-analyze").is_some());
    assert!(cx.debug_bounds("flow-return-to-question").is_some());
    assert!(cx.debug_bounds("flow-question-answer-bar").is_none());

    click(cx, "flow-return-to-question");
    assert!(cx.debug_bounds("flow-question-brief-doc").is_some());
    assert!(cx.debug_bounds("flow-question-answer-bar").is_some());
    assert!(cx.debug_bounds("flow-record-primary").is_none());

    click(cx, "flow-rail-step-code");
    assert!(cx.debug_bounds("flow-selected-step-code").is_some());
    assert!(cx.debug_bounds("flow-return-to-question").is_some());
    click(cx, "flow-return-to-question");
    assert!(cx.debug_bounds("flow-question-answer-bar").is_some());
    assert_eq!(label_count(cx, "Waiting on you"), 1);

    cleanup(home);
}

#[gpui_kit::gpui::test]
fn a_plan_approval_takes_yes_with_its_note(cx: &mut TestAppContext) {
    let _guard = hold_home();
    let home = scratch_home("plan-answer");
    cx.update(gpui_kit::init);
    cx.update(theme::apply_kit_theme);
    let repo = seed_plan_repo(&home);
    let question = repo.join(".scratch/run-plan/questions/01.md");

    let (handle, _page) = open_app(cx, vec![repo]);
    let cx = VisualTestContext::from_window(handle.into(), cx).into_mut();
    settle(cx);
    click(cx, "flow-card-repo-a-run-plan");

    // Before a side is picked, the helper says a typed prompt sends the plan
    // back. Picking `yes` names the outcome, keeps the note a note, and does
    // not send on its own.
    assert!(
        has_label_containing(cx, "Sending this rejects the plan."),
        "before a side is picked, typing a prompt would reject the plan: {:?}",
        labels(cx)
    );
    click(cx, "flow-answer-yes");
    assert!(
        has_label(cx, "Approve and start coding"),
        "the plan approval CTA names its outcome"
    );
    assert!(
        !has_label_containing(cx, "Sending this rejects the plan."),
        "picking `yes` clears the rejection warning from the field: {:?}",
        labels(cx)
    );
    let text = fs::read_to_string(&question).expect("the question file");
    assert!(
        text.contains("state: open") && !text.contains("answer:"),
        "picking a side alone does not answer:\n{text}"
    );

    click(cx, "flow-answer-field");
    cx.simulate_input("looks good");
    settle(cx);
    click(cx, "flow-answer-submit");
    let text = fs::read_to_string(&question).expect("the question file");
    assert!(
        text.contains("answer: yes: looks good"),
        "the literal yes travels with the note:\n{text}"
    );
    assert!(text.contains("state: answered"), "{text}");
    assert!(
        cx.debug_bounds("flow-run-question").is_some(),
        "the card waits for the next scan"
    );
    assert!(
        cx.debug_bounds("flow-answer-pending").is_some(),
        "the pending answer says it is waiting for the scan"
    );

    // A duplicate submit while the scan is pending is disabled: with the
    // question file already gone, a second write would have shown an error.
    fs::remove_file(&question).expect("question file");
    click(cx, "flow-answer-submit");
    assert!(
        cx.debug_bounds("flow-answer-error").is_none(),
        "the duplicate submit never reached the host"
    );
    advance_scan(cx);
    assert!(
        cx.debug_bounds("flow-run-question").is_none(),
        "the next scan closes the answered card"
    );

    cleanup(home);
}

#[gpui_kit::gpui::test]
fn a_plan_rejection_writes_literal_no_with_its_note(cx: &mut TestAppContext) {
    let _guard = hold_home();
    let home = scratch_home("plan-no");
    cx.update(gpui_kit::init);
    cx.update(theme::apply_kit_theme);
    let repo = seed_plan_repo(&home);
    let question = repo.join(".scratch/run-plan/questions/01.md");

    let (handle, _page) = open_app(cx, vec![repo]);
    let cx = VisualTestContext::from_window(handle.into(), cx).into_mut();
    settle(cx);
    click(cx, "flow-card-repo-a-run-plan");

    click(cx, "flow-answer-no");
    assert!(
        has_label(cx, "Send prompt to analyze"),
        "the plan rejection CTA names where it goes"
    );
    click(cx, "flow-answer-field");
    cx.simulate_input("make the API async");
    settle(cx);
    click(cx, "flow-answer-submit");

    let text = fs::read_to_string(&question).expect("the question file");
    assert!(
        text.contains("answer: no: make the API async"),
        "the literal no travels with the note:\n{text}"
    );
    assert!(
        !text.contains("answer: send back") && !text.contains("answer: hold"),
        "the answer is the engine's word, not the button's:\n{text}"
    );
    assert!(text.contains("state: answered"), "{text}");

    cleanup(home);
}

#[gpui_kit::gpui::test]
fn a_plan_prompt_alone_sends_the_plan_back_to_analyze(cx: &mut TestAppContext) {
    let _guard = hold_home();
    let home = scratch_home("plan-prompt");
    cx.update(gpui_kit::init);
    cx.update(theme::apply_kit_theme);
    let repo = seed_plan_repo(&home);
    let question = repo.join(".scratch/run-plan/questions/01.md");

    let (handle, _page) = open_app(cx, vec![repo]);
    let cx = VisualTestContext::from_window(handle.into(), cx).into_mut();
    settle(cx);
    click(cx, "flow-card-repo-a-run-plan");
    assert!(
        has_label(cx, "Send it back to analyze"),
        "the plan gate names the return to analyze"
    );

    // No side is picked: the prompt is itself the answer `no`.
    click(cx, "flow-answer-field");
    cx.simulate_input("keep the rail but add a task");
    settle(cx);
    assert!(
        has_label(cx, "Send prompt to analyze"),
        "typing a prompt arms the return to analyze"
    );
    click(cx, "flow-answer-submit");

    let text = fs::read_to_string(&question).expect("the question file");
    assert!(
        text.contains("answer: no: keep the rail but add a task"),
        "the prompt travels as `no: <prompt>`:\n{text}"
    );
    assert!(text.contains("state: answered"), "{text}");

    cleanup(home);
}

#[gpui_kit::gpui::test]
fn a_plan_gate_is_keyboard_only_reachable_and_usable(cx: &mut TestAppContext) {
    let _guard = hold_home();
    let home = scratch_home("plan-keyboard");
    cx.update(gpui_kit::init);
    cx.update(theme::apply_kit_theme);
    let repo = seed_plan_repo(&home);
    let question = repo.join(".scratch/run-plan/questions/01.md");

    let (handle, page) = open_app(cx, vec![repo]);
    let cx = VisualTestContext::from_window(handle.into(), cx).into_mut();
    settle(cx);
    click(cx, "flow-card-repo-a-run-plan");

    // A new question takes focus on its title, so a screen reader announces
    // what the run is waiting for; Tab then walks the controls in order.
    let (title, yes, no) = page.read_with(cx, |page, _| page.question_focus_for_probe());
    assert_eq!(
        cx.update(|window, cx| window.focused(cx)),
        title,
        "a new question focuses its title for announcement"
    );
    // The evidence action sits in the tab ring between the title and the
    // sides, so it is reachable by Tab, never only by Shift+Tab.
    let mut after_title = Vec::new();
    for _ in 0..3 {
        cx.simulate_keystrokes("tab");
        settle(cx);
        let focused = cx.update(|window, cx| window.focused(cx));
        if focused == no {
            break;
        }
        after_title.push(focused);
    }
    assert!(
        !after_title.contains(&yes),
        "the right radio side is not reached before the left one"
    );
    assert_eq!(
        cx.update(|window, cx| window.focused(cx)),
        no,
        "Tab reaches the left radio side first among the sides"
    );
    assert!(
        !after_title.is_empty(),
        "the card's evidence action is in the tab ring after the title, before the sides"
    );
    cx.simulate_keystrokes("space");
    // `simulate_keystrokes` dispatches KeyDown only; GPUI's keyboard click is
    // completed by the matching KeyUp, as a real keyboard sends.
    cx.simulate_event(gpui::KeyUpEvent {
        keystroke: gpui::Keystroke::parse("space").expect("the space keystroke"),
    });
    settle(cx);
    assert!(
        has_label(cx, "Send prompt to analyze"),
        "Space on the left radio chooses the return to analyze"
    );
    cx.simulate_keystrokes("up");
    settle(cx);
    assert!(
        has_label(cx, "Approve and start coding"),
        "an arrow key moves the radio choice to the approval side"
    );
    cx.simulate_keystrokes("tab");
    settle(cx);
    assert_eq!(
        cx.update(|window, cx| window.focused(cx)),
        yes,
        "Tab moves to the right radio side"
    );
    cx.simulate_keystrokes("space");
    cx.simulate_event(gpui::KeyUpEvent {
        keystroke: gpui::Keystroke::parse("space").expect("the space keystroke"),
    });
    settle(cx);
    cx.simulate_keystrokes("up");
    settle(cx);
    assert!(
        has_label(cx, "Send prompt to analyze"),
        "an arrow key on the right radio moves the choice back"
    );
    cx.simulate_keystrokes("tab");
    settle(cx);
    cx.simulate_input("keep the rail but add a task");
    settle(cx);
    assert!(
        has_label(cx, "Send prompt to analyze"),
        "typing into the focused prompt field keeps the return action armed"
    );
    assert!(
        !fs::read_to_string(&question)
            .expect("question file")
            .contains("answer:"),
        "keyboard selection alone does not submit the answer"
    );

    cleanup(home);
}

#[gpui_kit::gpui::test]
fn the_result_gate_uses_its_copy_and_writes_literal_no(cx: &mut TestAppContext) {
    let _guard = hold_home();
    let home = scratch_home("result-copy");
    cx.update(gpui_kit::init);
    cx.update(theme::apply_kit_theme);
    let repo = seed_result_repo(&home);
    let question = repo.join(".scratch/run-result/questions/01.md");

    let (handle, _page) = open_app(cx, vec![repo]);
    let cx = VisualTestContext::from_window(handle.into(), cx).into_mut();
    settle(cx);
    click(cx, "flow-card-repo-a-run-result");

    assert!(
        has_label(cx, "Approve the result") && has_label(cx, "Hold the result"),
        "the result gate offers its approved sides"
    );
    assert!(
        has_label(
            cx,
            "The result is ready. Approve to finish the run and clean up, or hold to keep the worktrees for review."
        ),
        "the result card explains the choice in one short sentence"
    );
    assert!(
        has_label(cx, "Finishes the run and removes the worktrees.")
            && has_label(cx, "Stops here and keeps the worktrees."),
        "each side names the consequence in the card"
    );
    assert!(
        has_label(cx, "Summary · summary.md"),
        "the result gate names summary.md by file: {:?}",
        labels(cx)
    );
    assert!(
        cx.debug_bounds("flow-question-evidence-line-text-0")
            .is_none()
            && cx.debug_bounds("flow-question-brief-doc").is_some(),
        "the result gate renders summary.md inline once: {:?}",
        labels(cx)
    );
    assert!(
        cx.debug_bounds("flow-question-brief").is_some(),
        "the summary preview has the single brief opener: {:?}",
        labels(cx)
    );
    assert!(
        !has_label(cx, "Approve the plan"),
        "the plan copy is not shown for the result gate"
    );
    assert!(has_label(cx, "Open brief"));
    assert!(
        has_label(cx, "Choose a side"),
        "no side is picked until the person picks one"
    );
    assert!(
        bounds(cx, "flow-answer-no").origin.x < bounds(cx, "flow-answer-yes").origin.x,
        "Hold is the left choice and Approve the right one"
    );
    assert!(
        cx.debug_bounds("flow-run-card-abandon").is_some() && has_label(cx, "Abandon run"),
        "Abandon run lives on the card"
    );

    click(cx, "flow-answer-yes");
    assert!(
        has_label(cx, "Approve result"),
        "the result approval CTA is `Approve result`"
    );
    let text = fs::read_to_string(&question).expect("the question file");
    assert!(
        !text.contains("answer:"),
        "picking a side alone does not answer:\n{text}"
    );

    click(cx, "flow-answer-no");
    assert!(
        has_label(cx, "Hold the run"),
        "the result hold CTA is `Hold the run`"
    );
    click(cx, "flow-answer-field");
    cx.simulate_input("keep the worktrees for now");
    settle(cx);
    click(cx, "flow-answer-submit");

    let text = fs::read_to_string(&question).expect("the question file");
    assert!(
        text.contains("answer: no: keep the worktrees for now"),
        "hold writes the literal no, never `hold`:\n{text}"
    );
    assert!(text.contains("state: answered"), "{text}");

    cleanup(home);
}

#[gpui_kit::gpui::test]
fn a_custom_approval_uses_neutral_labels_and_its_real_graph_consequences(cx: &mut TestAppContext) {
    let _guard = hold_home();
    let home = scratch_home("custom-approval");
    cx.update(gpui_kit::init);
    cx.update(theme::apply_kit_theme);
    let repo = seed_custom_approval_repo(&home);
    let question = repo.join(".scratch/run-ship/questions/01.md");

    let (handle, _page) = open_app(cx, vec![repo]);
    let cx = VisualTestContext::from_window(handle.into(), cx).into_mut();
    settle(cx);
    click(cx, "flow-card-repo-a-run-ship");

    assert!(
        has_label(cx, "Approve") && has_label(cx, "Reject"),
        "a custom approval uses neutral labels"
    );
    assert!(
        has_label(cx, "Continues to build.") && has_label(cx, "Sends the run back to draft."),
        "the consequences are the real graph edges"
    );
    assert!(
        !has_label(cx, "Approve the plan") && !has_label(cx, "Hold the result"),
        "the shipped gate copy is not borrowed for another approval"
    );
    assert!(
        !has_label(cx, "Open brief"),
        "a custom approval has no shipped plan/result brief"
    );
    assert!(
        cx.debug_bounds("flow-question-evidence-preview").is_none(),
        "a custom approval shows no shipped evidence preview"
    );

    click(cx, "flow-answer-yes");
    assert!(has_label(cx, "Send approval"));
    click(cx, "flow-answer-no");
    assert!(has_label(cx, "Send rejection"));
    click(cx, "flow-answer-submit");
    let text = fs::read_to_string(&question).expect("the question file");
    assert!(text.contains("answer: no"), "{text}");
    assert!(text.contains("state: answered"), "{text}");

    cleanup(home);
}

#[gpui_kit::gpui::test]
fn a_generic_select_question_keeps_its_controls_without_a_brief(cx: &mut TestAppContext) {
    let _guard = hold_home();
    let home = scratch_home("generic-select");
    cx.update(gpui_kit::init);
    cx.update(theme::apply_kit_theme);
    let repo = seed_repo(&home);
    seed_spec(&repo, "run-select", "Select run", "Body.");
    seed_workflow(
        &repo,
        "run-select",
        "[[step]]\nid = \"code\"\nkind = \"harness\"\nskill = \"code\"\n",
    );
    seed_run(
        &repo,
        "run-select",
        "waiting",
        "code",
        &[("code", "-", 1, "waiting", "2026-11-21T12:00:00Z")],
    );
    seed_question(
        &repo,
        "run-select",
        1,
        "select",
        "keep the rail, drop the rail",
        "code",
        "Question 01: Which rail should survive?",
    );

    let (handle, _page) = open_app(cx, vec![repo.clone()]);
    let cx = VisualTestContext::from_window(handle.into(), cx).into_mut();
    settle(cx);
    click(cx, "flow-card-repo-a-run-select");

    assert!(
        cx.debug_bounds("flow-answer-option-0").is_some()
            && cx.debug_bounds("flow-answer-option-1").is_some(),
        "the generic option controls stay"
    );
    assert!(
        cx.debug_bounds("flow-question-brief").is_none(),
        "a generic question has no plan/result brief"
    );
    click(cx, "flow-answer-option-1");
    let text = fs::read_to_string(repo.join(".scratch/run-select/questions/01.md"))
        .expect("the question file");
    assert!(
        text.contains("state: open") && !text.contains("answer:"),
        "choosing a row alone does not answer; the Answer button does:\n{text}"
    );
    click(cx, "flow-answer-submit");
    let text = fs::read_to_string(repo.join(".scratch/run-select/questions/01.md"))
        .expect("the question file");
    assert!(text.contains("answer: drop the rail"), "{text}");
    assert!(text.contains("state: answered"), "{text}");

    cleanup(home);
}

#[gpui_kit::gpui::test]
fn a_select_question_chooses_one_row_and_writes_it_only_on_answer(cx: &mut TestAppContext) {
    let _guard = hold_home();
    let home = scratch_home("typed-select");
    cx.update(gpui_kit::init);
    cx.update(theme::apply_kit_theme);
    let options = ["Keep the rail", "Drop the rail"];
    let (repo, question) =
        seed_typed_question(&home, "select", &options, "Which rail should survive?");

    let (handle, _page) = open_app(cx, vec![repo]);
    let cx = VisualTestContext::from_window(handle.into(), cx).into_mut();
    settle(cx);
    click(cx, "flow-card-repo-a-run-typed");

    assert!(
        cx.debug_bounds("flow-answer-option-0").is_some()
            && cx.debug_bounds("flow-answer-option-1").is_some(),
        "select renders one list of option rows"
    );
    assert!(
        cx.debug_bounds("flow-answer-field").is_none()
            && cx.debug_bounds("flow-answer-area").is_none(),
        "select answers through its rows, not a text field"
    );
    assert!(
        cx.debug_bounds("flow-question-options").is_some(),
        "the option rows are one named options group"
    );
    assert_eq!(
        role_of(cx, "Keep the rail"),
        Some(Role::RadioButton),
        "AT sees a single-choice radio row"
    );
    assert_eq!(role_of(cx, "Drop the rail"), Some(Role::RadioButton));
    assert!(
        has_label(cx, "Choose an option before answering."),
        "the disabled Answer says why: {:?}",
        labels(cx)
    );

    // Pressing Answer before choosing does not write an answer.
    click(cx, "flow-answer-submit");
    let text = fs::read_to_string(&question).expect("the question file");
    assert!(
        text.contains("state: open") && !text.contains("answer:"),
        "an unanswered select writes nothing:\n{text}"
    );
    assert!(cx.debug_bounds("flow-answer-error").is_some());

    // Choosing a second row replaces the choice; choosing alone never submits.
    click(cx, "flow-answer-option-1");
    click(cx, "flow-answer-option-0");
    let text = fs::read_to_string(&question).expect("the question file");
    assert!(
        text.contains("state: open") && !text.contains("answer:"),
        "choosing a row waits for Answer:\n{text}"
    );
    assert!(
        !has_label(cx, "Choose an option before answering."),
        "the reason clears once a valid option is chosen"
    );
    click(cx, "flow-answer-submit");
    let text = fs::read_to_string(&question).expect("the question file");
    assert!(text.contains("answer: Keep the rail"), "{text}");
    assert!(text.contains("state: answered"), "{text}");
    assert!(
        cx.debug_bounds("flow-answer-pending").is_some(),
        "the card stays until the next scan"
    );
    advance_scan(cx);
    assert!(cx.debug_bounds("flow-run-question").is_none());

    cleanup(home);
}

#[gpui_kit::gpui::test]
fn a_select_question_is_keyboard_operable_and_returns_focus_when_closed(cx: &mut TestAppContext) {
    let _guard = hold_home();
    let home = scratch_home("typed-select-keyboard");
    cx.update(gpui_kit::init);
    cx.update(theme::apply_kit_theme);
    let (repo, question) = seed_typed_question(
        &home,
        "select",
        &["Keep the rail", "Drop the rail"],
        "Which rail should survive?",
    );

    let (handle, page) = open_app(cx, vec![repo]);
    let cx = VisualTestContext::from_window(handle.into(), cx).into_mut();
    settle(cx);
    click(cx, "flow-card-repo-a-run-typed");
    let (title, _, _) = page.read_with(cx, |page, _| page.question_focus_for_probe());
    assert_eq!(
        cx.update(|window, cx| window.focused(cx)),
        title,
        "a new question focuses its title for announcement"
    );

    // Title -> first option row; Space selects it without submitting; Tab
    // walks on to the Answer button and Enter submits.
    press_key(cx, "tab");
    press_key(cx, "space");
    let text = fs::read_to_string(&question).expect("the question file");
    assert!(
        text.contains("state: open") && !text.contains("answer:"),
        "keyboard selection does not bypass Answer:\n{text}"
    );
    press_key(cx, "tab");
    press_key(cx, "tab");
    press_key(cx, "enter");
    let text = fs::read_to_string(&question).expect("the question file");
    assert!(text.contains("answer: Keep the rail"), "{text}");
    assert!(text.contains("state: answered"), "{text}");

    advance_scan(cx);
    assert!(cx.debug_bounds("flow-run-question").is_none());
    let run_focus = page.read_with(cx, |page, _| page.run_focus_handle());
    assert_eq!(
        cx.update(|window, cx| window.focused(cx)),
        Some(run_focus),
        "closing the card returns focus to the run pane"
    );

    cleanup(home);
}

#[gpui_kit::gpui::test]
fn a_multi_question_toggles_options_and_writes_them_in_option_order(cx: &mut TestAppContext) {
    let _guard = hold_home();
    let home = scratch_home("typed-multi");
    cx.update(gpui_kit::init);
    cx.update(theme::apply_kit_theme);
    let options = ["Keep the rail", "Add tests", "Drop the rail"];
    let (repo, question) =
        seed_typed_question(&home, "multi", &options, "Which changes should land?");

    let (handle, _page) = open_app(cx, vec![repo]);
    let cx = VisualTestContext::from_window(handle.into(), cx).into_mut();
    settle(cx);
    click(cx, "flow-card-repo-a-run-typed");

    assert_eq!(
        role_of(cx, "Keep the rail"),
        Some(Role::CheckBox),
        "AT sees a checkbox row for multi"
    );
    assert_eq!(role_of(cx, "Add tests"), Some(Role::CheckBox));
    assert!(
        has_label(cx, "Choose at least one option before answering."),
        "the disabled Answer says why: {:?}",
        labels(cx)
    );

    // Tick in reverse order and toggle one twice: the canonical answer lists
    // the chosen options in declaration order, each once.
    click(cx, "flow-answer-option-2");
    click(cx, "flow-answer-option-0");
    click(cx, "flow-answer-option-1");
    click(cx, "flow-answer-option-1");
    let text = fs::read_to_string(&question).expect("the question file");
    assert!(
        text.contains("state: open") && !text.contains("answer:"),
        "ticking alone does not answer:\n{text}"
    );
    click(cx, "flow-answer-submit");
    let text = fs::read_to_string(&question).expect("the question file");
    assert!(
        text.contains("answer: Keep the rail, Drop the rail"),
        "multi writes its subset, comma-separated in option order:\n{text}"
    );
    assert!(text.contains("state: answered"), "{text}");

    cleanup(home);
}

#[gpui_kit::gpui::test]
fn a_multi_question_is_keyboard_toggleable_and_answerable(cx: &mut TestAppContext) {
    let _guard = hold_home();
    let home = scratch_home("typed-multi-keyboard");
    cx.update(gpui_kit::init);
    cx.update(theme::apply_kit_theme);
    let (repo, question) = seed_typed_question(
        &home,
        "multi",
        &["Keep the rail", "Drop the rail"],
        "Which changes should land?",
    );

    let (handle, page) = open_app(cx, vec![repo]);
    let cx = VisualTestContext::from_window(handle.into(), cx).into_mut();
    settle(cx);
    click(cx, "flow-card-repo-a-run-typed");
    let (title, _, _) = page.read_with(cx, |page, _| page.question_focus_for_probe());
    assert_eq!(
        cx.update(|window, cx| window.focused(cx)),
        title,
        "the title is the first focus stop"
    );

    press_key(cx, "tab");
    press_key(cx, "space");
    press_key(cx, "tab");
    press_key(cx, "space");
    let text = fs::read_to_string(&question).expect("the question file");
    assert!(
        text.contains("state: open") && !text.contains("answer:"),
        "keyboard toggles wait for Answer:\n{text}"
    );
    press_key(cx, "tab");
    press_key(cx, "enter");
    let text = fs::read_to_string(&question).expect("the question file");
    assert!(
        text.contains("answer: Keep the rail, Drop the rail"),
        "keyboard toggles write the same canonical answer:\n{text}"
    );
    assert!(text.contains("state: answered"), "{text}");

    cleanup(home);
}

#[gpui_kit::gpui::test]
fn a_text_question_renders_a_text_area_and_writes_the_typed_answer(cx: &mut TestAppContext) {
    let _guard = hold_home();
    let home = scratch_home("typed-text");
    cx.update(gpui_kit::init);
    cx.update(theme::apply_kit_theme);
    let (repo, question) = seed_typed_question(&home, "text", &[], "What should change?");

    let (handle, page) = open_app(cx, vec![repo]);
    let cx = VisualTestContext::from_window(handle.into(), cx).into_mut();
    settle(cx);
    click(cx, "flow-card-repo-a-run-typed");

    assert!(
        cx.debug_bounds("flow-answer-area").is_some(),
        "text renders the multi-line area"
    );
    assert!(
        cx.debug_bounds("flow-answer-field").is_none()
            && cx.debug_bounds("flow-answer-option-0").is_none(),
        "text does not reuse the single-line field or option rows"
    );
    assert!(
        has_label(cx, "Write an answer before answering."),
        "the disabled Answer says why: {:?}",
        labels(cx)
    );
    // The text area is the next keyboard stop after the title: Tab lands in
    // it, so typing needs no pointer.
    press_key(cx, "tab");
    cx.simulate_input("  looks good, ship it  ");
    settle(cx);
    assert!(
        !has_label(cx, "Write an answer before answering."),
        "typing clears the reason"
    );
    click(cx, "flow-answer-submit");
    let text = fs::read_to_string(&question).expect("the question file");
    assert!(
        text.contains("answer: looks good, ship it"),
        "the trimmed text is written as the answer:\n{text}"
    );
    assert!(text.contains("state: answered"), "{text}");
    assert_eq!(
        page.read_with(cx, |page, cx| page.answer_area_draft_for_probe(cx)),
        "",
        "the text area is cleared once the answer is sent"
    );
    advance_scan(cx);
    assert!(cx.debug_bounds("flow-run-question").is_none());

    cleanup(home);
}

#[gpui_kit::gpui::test]
fn open_brief_shows_real_plan_files_and_closes_through_one_history_step(cx: &mut TestAppContext) {
    let _guard = hold_home();
    let home = scratch_home("brief-plan");
    cx.update(gpui_kit::init);
    cx.update(theme::apply_kit_theme);
    cx.update(warp_flow::app::bind_keys);
    let repo = seed_plan_repo(&home);

    let (handle, page) = open_app(cx, vec![repo]);
    let cx = VisualTestContext::from_window(handle.into(), cx).into_mut();
    cx.update(|window, _| window.activate_window());
    settle(cx);
    click(cx, "flow-card-repo-a-run-plan");
    let base = history_len(cx, &page);

    // The brief opens once, read-only, over the card and names real files and
    // live provenance.
    click(cx, "flow-question-brief");
    assert!(cx.debug_bounds("flow-brief").is_some());
    assert!(has_label(cx, "Plan brief"));
    assert!(
        cx.debug_bounds("flow-brief-file-0").is_some()
            && cx.debug_bounds("flow-brief-file-body-0").is_some(),
        "the real planning document renders its body"
    );
    wait_for(cx, "the plan brief's files", |cx| {
        has_label(cx, "spec.md") && has_label(cx, "tasks.md") && has_label(cx, "plan.md")
    });
    assert_eq!(
        history_len(cx, &page),
        base + 1,
        "opening the brief pushes one history step"
    );
    let labels = labels(cx);
    assert!(
        labels
            .iter()
            .any(|label| label.contains("flow implement@3")),
        "the brief names the live workflow provenance: {labels:?}"
    );
    assert!(
        labels.iter().any(|label| label.contains("approve-plan")),
        "the brief names the question's step: {labels:?}"
    );
    assert!(
        has_label(cx, "Close") && has_label(cx, "Open in Documents"),
        "the footer offers Close and Open in Documents"
    );
    assert!(
        cx.debug_bounds("flow-brief-answer").is_none(),
        "the modal carries no answer form"
    );
    assert!(
        has_label(cx, "Approve the plan"),
        "the answer stays on the card"
    );

    // Close: one step, the card and run stay.
    click(cx, "flow-brief-close");
    assert!(cx.debug_bounds("flow-brief").is_none());
    assert_eq!(history_len(cx, &page), base);
    assert!(cx.debug_bounds("flow-run-question").is_some());
    assert!(cx.debug_bounds("flow-run").is_some());

    // ×: one step.
    click(cx, "flow-question-brief");
    assert_eq!(history_len(cx, &page), base + 1);
    click(cx, "flow-brief-x");
    assert!(cx.debug_bounds("flow-brief").is_none());
    assert_eq!(history_len(cx, &page), base);

    // Esc: one step.
    click(cx, "flow-question-brief");
    assert_eq!(history_len(cx, &page), base + 1);
    cx.simulate_keystrokes("escape");
    settle(cx);
    assert!(
        cx.debug_bounds("flow-brief").is_none(),
        "Esc closes the brief"
    );
    assert_eq!(history_len(cx, &page), base);
    assert!(
        cx.debug_bounds("flow-run-question").is_some(),
        "Esc closes the modal, not the run"
    );

    // Scrim: one step.
    click(cx, "flow-question-brief");
    assert_eq!(history_len(cx, &page), base + 1);
    let card = bounds(cx, "flow-brief-card");
    let outside = Point {
        x: card.origin.x - px(30.),
        y: card.origin.y + card.size.height / 2.,
    };
    cx.simulate_click(outside, Modifiers::default());
    settle(cx);
    assert!(
        cx.debug_bounds("flow-brief").is_none(),
        "a scrim press closes the brief"
    );
    assert_eq!(history_len(cx, &page), base);

    // Back (Alt+←): one step, still on the Run tab's question.
    click(cx, "flow-question-brief");
    assert_eq!(history_len(cx, &page), base + 1);
    cx.simulate_keystrokes("alt-left");
    settle(cx);
    assert!(
        cx.debug_bounds("flow-brief").is_none(),
        "Back closes the brief"
    );
    assert_eq!(history_len(cx, &page), base);
    assert!(cx.debug_bounds("flow-run").is_some());
    assert_eq!(screen(cx, &page), Some(Screen::Run));
    assert!(cx.debug_bounds("flow-run-question").is_some());

    // Open in Documents lands on the same real spec.md in the Documents tab.
    click(cx, "flow-question-brief");
    wait_for(cx, "the plan brief's files", |cx| has_label(cx, "spec.md"));
    click(cx, "flow-brief-open-documents");
    wait_for(cx, "the Documents tab's spec.md", |cx| {
        active_document(cx, &page) == Some("spec.md".to_owned())
    });
    assert!(cx.debug_bounds("flow-brief").is_none());
    assert_eq!(screen(cx, &page), Some(Screen::Documents));
    assert_eq!(active_document(cx, &page), Some("spec.md".to_owned()));
    assert_eq!(
        history_len(cx, &page),
        base + 1,
        "Open in Documents is one navigation step from the Run view"
    );
    click(cx, "flow-back");
    assert_eq!(screen(cx, &page), Some(Screen::Run));
    assert_eq!(history_len(cx, &page), base);

    cleanup(home);
}

#[gpui_kit::gpui::test]
fn the_result_gate_says_honestly_when_summary_is_missing(cx: &mut TestAppContext) {
    let _guard = hold_home();
    let home = scratch_home("result-missing-summary");
    cx.update(gpui_kit::init);
    cx.update(theme::apply_kit_theme);
    let repo = seed_result_repo(&home);
    fs::remove_file(repo.join(".scratch/run-result/summary.md")).expect("remove summary.md");

    let (handle, _page) = open_app(cx, vec![repo]);
    let cx = VisualTestContext::from_window(handle.into(), cx).into_mut();
    settle(cx);
    click(cx, "flow-card-repo-a-run-result");

    assert!(
        has_label(cx, "Summary · summary.md"),
        "the result gate still names the file it weighs: {:?}",
        labels(cx)
    );
    assert!(
        has_label(cx, "summary.md is not in this issue folder yet."),
        "missing evidence is said honestly: {:?}",
        labels(cx)
    );
    assert!(
        cx.debug_bounds("flow-question-evidence-line-text-0")
            .is_none(),
        "no preview line is invented when the document is absent"
    );

    cleanup(home);
}

#[gpui_kit::gpui::test]
fn the_result_brief_shows_summary_and_changed_files_and_opens_documents(cx: &mut TestAppContext) {
    let _guard = hold_home();
    let home = scratch_home("brief-result");
    cx.update(gpui_kit::init);
    cx.update(theme::apply_kit_theme);
    let repo = seed_result_repo(&home);

    let (handle, page) = open_app(cx, vec![repo]);
    let cx = VisualTestContext::from_window(handle.into(), cx).into_mut();
    settle(cx);
    click(cx, "flow-card-repo-a-run-result");
    let base = history_len(cx, &page);

    click(cx, "flow-question-brief");
    wait_for(cx, "the result brief's evidence", |cx| {
        cx.debug_bounds("flow-brief-file-0").is_some()
            && cx.debug_bounds("flow-brief-change-0").is_some()
    });
    assert!(has_label(cx, "Result brief"));
    assert!(has_label(cx, "summary.md"), "the brief names summary.md");
    assert!(
        has_label(cx, "src/lib.rs"),
        "the brief names the changed file"
    );
    assert!(
        cx.debug_bounds("flow-brief-file-body-0").is_some(),
        "summary.md renders its real body"
    );
    let description = cx.update(|window, _| {
        window
            .find_by_label("src/lib.rs")
            .description()
            .unwrap_or_default()
            .to_owned()
    });
    assert!(
        description.contains("agent/01-demo")
            && description.contains("main")
            && description.contains("task 01"),
        "the changed file names its live branch provenance: {description}"
    );
    assert_eq!(history_len(cx, &page), base + 1);
    assert!(
        has_label(cx, "Close") && has_label(cx, "Open in Documents"),
        "the result brief offers the footer actions"
    );
    assert!(
        cx.debug_bounds("flow-brief-answer").is_none(),
        "the modal carries no answer form"
    );

    click(cx, "flow-brief-open-documents");
    wait_for(cx, "the Documents tab's summary.md", |cx| {
        active_document(cx, &page) == Some("summary.md".to_owned())
    });
    assert!(cx.debug_bounds("flow-brief").is_none());
    assert_eq!(screen(cx, &page), Some(Screen::Documents));
    assert_eq!(active_document(cx, &page), Some("summary.md".to_owned()));
    assert_eq!(history_len(cx, &page), base + 1);

    cleanup(home);
}

#[gpui_kit::gpui::test]
fn the_run_header_shows_branch_worktree_run_id_and_flow_without_static_labels(
    cx: &mut TestAppContext,
) {
    let _guard = hold_home();
    let home = scratch_home("run-header");
    cx.update(gpui_kit::init);
    cx.update(theme::apply_kit_theme);
    let repo = seed_result_repo(&home);
    fs::create_dir_all(repo.join(".worktrees/agent-01-demo")).expect("task worktree folder");

    let (handle, _page) = open_app(cx, vec![repo]);
    let cx = VisualTestContext::from_window(handle.into(), cx).into_mut();
    settle(cx);
    click(cx, "flow-card-repo-a-run-result");

    assert!(
        cx.debug_bounds("flow-run-branch").is_some()
            && cx.debug_bounds("flow-run-worktree").is_some(),
        "the header shows the task's branch and existing worktree"
    );
    assert!(has_label(cx, "agent/01-demo"), "the branch name is shown");
    assert!(
        has_label(cx, "agent-01-demo"),
        "the worktree folder is shown"
    );
    assert!(has_label(cx, "run-result"), "the run id is shown");
    assert!(has_label(cx, "implement@3"), "the flow is shown");
    assert!(
        cx.update(|window, _| {
            let head = window.within("flow-run-head");
            head.try_find_by_label("Repository").is_none()
                && head.try_find_by_label("Run ID").is_none()
                && head.try_find_by_label("Flow").is_none()
        }),
        "the header no longer carries static labels"
    );
    assert!(
        cx.debug_bounds("flow-run-copy-id").is_some(),
        "the run id keeps its copy button"
    );
}
