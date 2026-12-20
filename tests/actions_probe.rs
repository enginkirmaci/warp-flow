//! Headless probes for the run screen's action row and the window's driving
//! signals: Start reaches the host, Pause/Resume/Abandon follow the host's
//! phase, the live engine log appears, a refused start shows one readable line,
//! and the board marks the run this window is driving.
//!
//! The host is the real one with a fake driver through `Host::with_factory`, so
//! no probe reaches warp-agent's door.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread;
use std::time::{Duration, Instant};

use gpui::{Modifiers, Point, TestAppContext, VisualTestContext, WindowHandle, px, size};
use warp_flow::app::Launch;
use warp_flow::host::{self, Driver, DriverContext, Host, Phase};
use warp_flow::store;
use warp_flow::theme;
use warp_flow::ui::window::FlowApp;
use warp_flow_core::control::{Control, Signal};
use warp_flow_core::run::RunStatus;

/// `HOME` is process-global and `gpui_kit::init` resolves the shared settings
/// from it, so the scenarios take turns on one lock.
static HOME_LOCK: Mutex<()> = Mutex::new(());

fn hold_home() -> MutexGuard<'static, ()> {
    HOME_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// A fresh home under the system temp dir, pointed at by `HOME` for the
/// scenario. Every probe sets its own, so no developer settings are read.
fn scratch_home(name: &str) -> PathBuf {
    let home = std::env::temp_dir().join(format!(
        "warpflow-actions-probe-{name}-{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&home);
    std::fs::create_dir_all(&home).expect("scratch home");
    // SAFETY: every probe holds HOME_LOCK for its whole scenario, so no other
    // thread reads the environment while it is changed.
    unsafe { std::env::set_var("HOME", &home) };
    home
}

fn cleanup(home: PathBuf) {
    let _ = std::fs::remove_dir_all(home);
}

/// A throwaway git repository with one committed issue folder. The scan only
/// shows folders inside a repository the owner configured.
fn seed_repo(home: &Path, name: &str, with_workflow: bool) -> (PathBuf, PathBuf) {
    let repo = home.join(name);
    fs::create_dir_all(&repo).expect("repository folder");
    run_git(&repo, &["init", "--initial-branch=main", "--quiet"]);
    run_git(&repo, &["config", "user.email", "probe@example.com"]);
    run_git(&repo, &["config", "user.name", "UI Probe"]);
    run_git(&repo, &["config", "commit.gpgsign", "false"]);
    fs::write(repo.join("readme.md"), "probe\n").expect("readme");
    fs::create_dir_all(warp_flow_core::layout::dir(&repo)).expect("the .flow folder");

    let issue = repo.join(".scratch/demo");
    fs::create_dir_all(issue.join("issues")).expect("issue folder");
    fs::write(
        issue.join("spec.md"),
        "---\nstatus: ready-for-agent\n---\n\n# Probe run\n\nBody.\n",
    )
    .expect("spec.md");
    if with_workflow {
        fs::write(
            warp_flow_core::layout::pinned_workflow(&issue),
            "schema = 3\nname = \"probe\"\nrevision = 1\n\n[[step]]\n\
             id = \"work\"\nkind = \"harness\"\nskill = \"code\"\n",
        )
        .expect("workflow.toml");
    }
    run_git(&repo, &["add", "-A"]);
    run_git(&repo, &["commit", "--quiet", "-m", "probe"]);
    (repo, issue.canonicalize().expect("canonical issue"))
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

/// The fake engine behind the window: it logs, then waits until the probe asks
/// it to stop or a fresh run's window closes. A resumed run finishes at once, so
/// the probe does not wait for a second start window.
struct UiDriver {
    context: DriverContext,
}

impl UiDriver {
    /// A record the host can resume from, as the engine's own `run.md` is.
    fn record(&self, status: &str) {
        let path = self.context.issue.join("run.md");
        let _ = fs::write(
            &path,
            format!(
                "---\nissue: demo\nworkflow: probe\nrevision: 1\nstatus: {status}\n---\n\n# Run\n"
            ),
        );
    }
}

impl Driver for UiDriver {
    fn run(&mut self) -> warp_flow_core::Result<RunStatus> {
        self.record("running");
        self.context
            .log
            .push("work attempt 1: ui probe: the engine is driving");
        let budget = if self.context.mode.is_resume() {
            Duration::from_millis(20)
        } else {
            Duration::from_secs(5)
        };
        let deadline = Instant::now() + budget;
        loop {
            match self.context.control.check() {
                Signal::Pause => {
                    self.record("paused");
                    self.context
                        .log
                        .push("work attempt 1: ui probe: paused at a boundary");
                    return Ok(RunStatus::Paused);
                }
                Signal::Abandon => {
                    self.record("abandoned");
                    self.context
                        .log
                        .push("work attempt 1: ui probe: abandoned at a boundary");
                    return Ok(RunStatus::Abandoned);
                }
                Signal::Continue => {}
            }
            if Instant::now() >= deadline {
                self.record("done");
                self.context.log.push("work attempt 1: ui probe: done");
                return Ok(RunStatus::Done);
            }
            thread::sleep(Duration::from_millis(5));
        }
    }
}

fn fake_host() -> Arc<Host> {
    Arc::new(Host::with_factory(|context| {
        Ok(Box::new(UiDriver { context }) as Box<dyn Driver + Send>)
    }))
}

/// An open approval question in the issue folder, as the engine would leave
/// one while it waits on the person.
fn seed_open_question(issue: &Path) {
    fs::create_dir_all(issue.join("questions")).expect("questions folder");
    fs::write(
        issue.join("questions/01.md"),
        "---\nkind: approve\noptions: yes, no\nasked_by: work\nstate: open\n---\n\n\
         # Question 01: Land the plan?\n\nApprove or send it back.\n",
    )
    .expect("question file");
}

/// A fake engine that stops as soon as it declares the run waiting on a
/// question; a resume finishes it. The question file is seeded by the probe.
struct WaitingDriver {
    context: DriverContext,
}

impl Driver for WaitingDriver {
    fn run(&mut self) -> warp_flow_core::Result<RunStatus> {
        let run = self.context.issue.join("run.md");
        if self.context.mode.is_resume() {
            let _ = fs::write(
                &run,
                "---\nissue: demo\nworkflow: probe\nrevision: 1\nstatus: done\n---\n\n# Run\n",
            );
            self.context
                .log
                .push("work attempt 1: ui probe: resumed to done");
            return Ok(RunStatus::Done);
        }
        // The engine writes the question it is waiting on before it stops:
        // the question card appears with the Waiting phase.
        let questions = self.context.issue.join("questions");
        let _ = fs::create_dir_all(&questions);
        let _ = fs::write(
            questions.join("01.md"),
            "---\nkind: approve\noptions: yes, no\nasked_by: work\nstate: open\n---\n\n\
             # Question 01: Land the plan?\n\nApprove or send it back.\n",
        );
        let _ = fs::write(
            &run,
            "---\nissue: demo\nworkflow: probe\nrevision: 1\nstatus: waiting\n---\n\n# Run\n",
        );
        self.context
            .log
            .push("work attempt 1: ui probe: waiting on a question");
        Ok(RunStatus::Waiting)
    }
}

fn open_app(
    cx: &mut TestAppContext,
    repos: Vec<PathBuf>,
    host: Arc<Host>,
) -> (WindowHandle<FlowApp>, gpui::Entity<FlowApp>) {
    let mut page = None;
    // Wide enough that all seven lanes are on screen: a paused run sits in
    // the Paused lane, which is beyond the horizontal fold at 1500 px.
    let handle = cx.open_window(size(px(2400.), px(1600.)), |window, cx| {
        let app = FlowApp::with_host(Launch { repos }, host, window, cx);
        page = Some(cx.entity());
        app
    });
    (handle, page.expect("the window entity exists"))
}

/// Let the background scan and the host poll land, then paint the frame.
fn settle(cx: &mut VisualTestContext) {
    for _ in 0..3 {
        cx.run_until_parked();
        cx.update(|window, cx| drop(window.draw(cx)));
    }
}

fn selector(selector: &str) -> &'static str {
    Box::leak(selector.to_string().into_boxed_str())
}

fn bounds(cx: &mut VisualTestContext, name: &str) -> gpui::Bounds<gpui::Pixels> {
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

/// Open the run head's overflow menu, or leave it open if a previous step did.
fn open_run_menu(cx: &mut VisualTestContext) {
    if cx.debug_bounds("flow-run-menu").is_none() {
        click(cx, "flow-run-overflow");
    }
    assert!(
        cx.debug_bounds("flow-run-menu").is_some(),
        "the run head's overflow menu opens"
    );
}

/// Close the open overflow menu through its own trigger. Escape is the other
/// path and is covered by the menu-specific probe.
fn close_run_menu(cx: &mut VisualTestContext) {
    if cx.debug_bounds("flow-run-menu").is_some() {
        click(cx, "flow-run-overflow");
    }
    assert!(
        cx.debug_bounds("flow-run-menu").is_none(),
        "the overflow menu closes"
    );
}

/// Advance the host's 250 ms poll and paint until the run's phase satisfies
/// `ready`.
fn pump_until_phase(
    cx: &mut VisualTestContext,
    page: &gpui::Entity<FlowApp>,
    issue: &Path,
    what: &str,
    ready: impl Fn(Phase) -> bool,
) -> Phase {
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        cx.executor().advance_clock(host::POLL_INTERVAL);
        settle(cx);
        if let Some(phase) = phase_of(cx, page, issue)
            && ready(phase)
        {
            return phase;
        }
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        thread::sleep(Duration::from_millis(10));
    }
}

/// Advance the host's 250 ms poll and paint until `name` is in the frame.
/// A worker marks the phase before its driver writes its first log line, so
/// the snapshot that first says `running` may not carry that line yet.
fn pump_until_selector(cx: &mut VisualTestContext, name: &'static str, what: &str) {
    let deadline = Instant::now() + Duration::from_secs(10);
    while cx.debug_bounds(name).is_none() {
        cx.executor().advance_clock(host::POLL_INTERVAL);
        settle(cx);
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
    }
}

/// Stop the window's workers so no fake engine outlives its scenario.
fn stop_host(cx: &mut VisualTestContext, page: &gpui::Entity<FlowApp>) {
    page.read_with(cx, |page, _| {
        page.host_for_probe()
            .shutdown_within(Duration::from_millis(500));
    });
    settle(cx);
}

/// The host phase for `issue`, as the window's adopted snapshot shows it.
fn phase_of(
    cx: &mut VisualTestContext,
    page: &gpui::Entity<FlowApp>,
    issue: &Path,
) -> Option<Phase> {
    page.read_with(cx, |page, _| {
        page.host_snapshot_for_probe()
            .run(issue)
            .map(|run| run.phase)
    })
}

/// Open the run screen for the one run in the repository.
fn open_run_screen(cx: &mut VisualTestContext) {
    click(cx, "flow-card-repo-a-demo");
    assert!(
        cx.debug_bounds("flow-run").is_some(),
        "the run screen is open"
    );
}

#[gpui_kit::gpui::test]
fn start_pause_resume_done_follows_the_host_and_shows_the_live_log(cx: &mut TestAppContext) {
    let _guard = hold_home();
    let home = scratch_home("phases");
    cx.update(gpui_kit::init);
    cx.update(theme::apply_kit_theme);

    let (repo, issue) = seed_repo(&home, "repo-a", true);
    let (handle, page) = open_app(cx, vec![repo], fake_host());
    let cx = VisualTestContext::from_window(handle.into(), cx).into_mut();
    settle(cx);

    open_run_screen(cx);
    assert!(
        cx.debug_bounds("flow-run-start").is_some(),
        "a run that has never started offers Start"
    );
    open_run_menu(cx);
    assert!(cx.debug_bounds("flow-run-pause").is_none());
    assert!(cx.debug_bounds("flow-run-abandon").is_none());
    assert!(cx.debug_bounds("flow-run-resume").is_none());
    close_run_menu(cx);
    assert!(
        cx.debug_bounds("flow-record-log").is_none(),
        "nothing is driving it, so its selected step has no log"
    );

    click(cx, "flow-run-start");
    pump_until_phase(cx, &page, &issue, "the run to be driven", |phase| {
        phase == Phase::Running
    });
    open_run_menu(cx);
    assert!(
        cx.debug_bounds("flow-run-pause").is_some(),
        "a driven run offers Pause in the overflow menu"
    );
    assert!(
        cx.debug_bounds("flow-run-abandon").is_some(),
        "a driven run offers Abandon in the overflow menu"
    );
    assert!(
        cx.debug_bounds("flow-run-start").is_none(),
        "Start leaves while the run is driven"
    );
    pump_until_selector(
        cx,
        "flow-record-log-live-0",
        "the engine's first scoped line",
    );
    assert!(
        cx.debug_bounds("flow-record-log").is_some(),
        "the selected step's scoped live log appears with the host"
    );
    assert!(
        cx.debug_bounds("flow-activity").is_some(),
        "the title bar says a run is moving"
    );

    click(cx, "flow-run-pause");
    pump_until_phase(cx, &page, &issue, "the run to pause", |phase| {
        phase == Phase::Paused
    });
    assert_eq!(phase_of(cx, &page, &issue), Some(Phase::Paused));
    assert!(
        cx.debug_bounds("flow-run-resume").is_some(),
        "a paused run offers Resume"
    );
    open_run_menu(cx);
    assert!(
        cx.debug_bounds("flow-run-pause").is_none(),
        "Pause leaves the menu once the run is paused"
    );
    close_run_menu(cx);

    click(cx, "flow-run-resume");
    pump_until_phase(cx, &page, &issue, "the run to finish", |phase| {
        phase == Phase::Done
    });
    assert!(
        cx.debug_bounds("flow-run-start").is_none(),
        "a done run offers no Start at all, not a disabled one"
    );
    assert!(
        cx.debug_bounds("flow-run-resume").is_none(),
        "a done run cannot be resumed"
    );
    open_run_menu(cx);
    assert!(
        cx.debug_bounds("flow-run-abandon").is_none(),
        "a finished run has nothing to abandon"
    );
    close_run_menu(cx);

    stop_host(cx, &page);
    cleanup(home);
}

#[gpui_kit::gpui::test]
fn a_worker_that_cannot_reach_the_door_says_so(cx: &mut TestAppContext) {
    let _guard = hold_home();
    let home = scratch_home("door-down");
    cx.update(gpui_kit::init);
    cx.update(theme::apply_kit_theme);

    let (repo, issue) = seed_repo(&home, "repo-a", true);
    // The worker never reaches the engine, so it writes no log line; the
    // snapshot's own error is the only trace the run screen can show.
    let host = Arc::new(Host::with_factory(|_| {
        Err(warp_flow_core::Error::Harness(
            "the door is not published: probe".to_owned(),
        ))
    }));
    let (handle, page) = open_app(cx, vec![repo], host);
    let cx = VisualTestContext::from_window(handle.into(), cx).into_mut();
    settle(cx);

    open_run_screen(cx);
    click(cx, "flow-run-start");
    pump_until_phase(cx, &page, &issue, "the worker to fail", |phase| {
        phase == Phase::Failed
    });

    assert!(
        cx.debug_bounds("flow-run-action-error").is_some(),
        "a worker that failed before driving leaves one readable line"
    );

    stop_host(cx, &page);
    cleanup(home);
}

#[gpui_kit::gpui::test]
fn abandon_asks_once_and_then_stops_at_a_boundary(cx: &mut TestAppContext) {
    let _guard = hold_home();
    let home = scratch_home("abandon");
    cx.update(gpui_kit::init);
    cx.update(theme::apply_kit_theme);

    let (repo, issue) = seed_repo(&home, "repo-a", true);
    let (handle, page) = open_app(cx, vec![repo], fake_host());
    let cx = VisualTestContext::from_window(handle.into(), cx).into_mut();
    settle(cx);

    open_run_screen(cx);
    click(cx, "flow-run-start");
    pump_until_phase(cx, &page, &issue, "the run to be driven", |phase| {
        phase == Phase::Running
    });

    open_run_menu(cx);
    click(cx, "flow-run-abandon");
    assert!(
        cx.debug_bounds("flow-run-menu").is_some(),
        "arming Abandon keeps the menu open for the second press"
    );
    assert!(
        phase_of(cx, &page, &issue).is_some_and(Phase::is_driving),
        "the first press leaves the run driving"
    );

    // Leaving the menu disarms the press, so one press in the reopened menu
    // arms again instead of abandoning.
    close_run_menu(cx);
    open_run_menu(cx);
    click(cx, "flow-run-abandon");
    assert!(
        phase_of(cx, &page, &issue).is_some_and(Phase::is_driving),
        "closing the menu disarms the confirmation"
    );

    click(cx, "flow-run-abandon");
    pump_until_phase(cx, &page, &issue, "the run to abandon", |phase| {
        phase == Phase::Abandoned
    });
    assert_eq!(phase_of(cx, &page, &issue), Some(Phase::Abandoned));

    // The board marks the run while it is driven; after the abandon there is
    // no driver left, so the mark is gone.
    click(cx, "flow-run-back");
    assert!(cx.debug_bounds("flow-driving-demo").is_none());

    stop_host(cx, &page);
    cleanup(home);
}

#[gpui_kit::gpui::test]
fn a_driven_run_is_marked_on_its_board_card(cx: &mut TestAppContext) {
    let _guard = hold_home();
    let home = scratch_home("mark");
    cx.update(gpui_kit::init);
    cx.update(theme::apply_kit_theme);

    let (repo, issue) = seed_repo(&home, "repo-a", true);
    let (handle, page) = open_app(cx, vec![repo], fake_host());
    let cx = VisualTestContext::from_window(handle.into(), cx).into_mut();
    settle(cx);

    open_run_screen(cx);
    click(cx, "flow-run-start");
    pump_until_phase(cx, &page, &issue, "the run to be driven", Phase::is_driving);
    click(cx, "flow-run-back");
    assert!(
        cx.debug_bounds("flow-driving-demo").is_some(),
        "the board card carries a quiet driving mark"
    );

    stop_host(cx, &page);
    cleanup(home);
}

#[gpui_kit::gpui::test]
fn a_refused_start_shows_the_engines_own_line(cx: &mut TestAppContext) {
    let _guard = hold_home();
    let home = scratch_home("refused");
    cx.update(gpui_kit::init);
    cx.update(theme::apply_kit_theme);

    // An issue folder with no workflow.toml: preparation is the refusal.
    let (repo, issue) = seed_repo(&home, "repo-a", false);
    let (handle, page) = open_app(cx, vec![repo], fake_host());
    let cx = VisualTestContext::from_window(handle.into(), cx).into_mut();
    settle(cx);

    open_run_screen(cx);
    click(cx, "flow-run-start");
    // The worker prepares, so the refusal arrives through its phase and the
    // host snapshot rather than as the click's return value.
    pump_until_phase(cx, &page, &issue, "the refused start", |phase| {
        phase == Phase::Failed
    });
    assert!(
        cx.debug_bounds("flow-run-action-error").is_some(),
        "the refusal is one readable line on the run screen"
    );
    page.read_with(cx, |page, _| {
        let host = page.host_snapshot_for_probe();
        let error = host
            .runs
            .first()
            .and_then(|run| run.error.as_deref())
            .expect("the worker kept the engine's message");
        assert!(error.contains("workflow.toml"), "{error}");
        assert_eq!(
            host.runs.len(),
            1,
            "the refused start leaves one failed slot"
        );
    });

    cleanup(home);
}

#[gpui_kit::gpui::test]
fn a_paused_record_this_window_did_not_start_offers_resume(cx: &mut TestAppContext) {
    let _guard = hold_home();
    let home = scratch_home("takeover");
    cx.update(gpui_kit::init);
    cx.update(theme::apply_kit_theme);

    // A run paused by another process: the app is not driving it, but the
    // record says Resume is the takeover (decision 17).
    let (repo, issue) = seed_repo(&home, "repo-a", true);
    fs::write(
        issue.join("run.md"),
        "---\nissue: demo\nworkflow: probe\nrevision: 1\nstatus: paused\n---\n\n# Run\n",
    )
    .expect("run.md");

    let (handle, _page) = open_app(cx, vec![repo], fake_host());
    let cx = VisualTestContext::from_window(handle.into(), cx).into_mut();
    settle(cx);

    open_run_screen(cx);
    assert!(
        cx.debug_bounds("flow-run-resume").is_some(),
        "a paused record offers Resume even when this window never started it"
    );
    assert!(
        cx.debug_bounds("flow-run-start").is_none(),
        "Start would begin a fresh run over the paused record"
    );
    assert!(
        cx.debug_bounds("flow-run-pause").is_none(),
        "nothing is being driven, so there is nothing to pause"
    );

    cleanup(home);
}

/// Pausing a run that is waiting on a question is visible: the paused state
/// and Resume stay on screen beside the question card, the footer says the
/// answer is recorded rather than promising a resume, and the answer really
/// only records until Resume is pressed.
#[gpui_kit::gpui::test]
fn pausing_a_waiting_question_shows_the_pause_and_answers_for_resume(cx: &mut TestAppContext) {
    let _guard = hold_home();
    let home = scratch_home("paused-question");
    cx.update(gpui_kit::init);
    cx.update(theme::apply_kit_theme);

    let (repo, issue) = seed_repo(&home, "repo-a", true);
    let (handle, page) = open_app(cx, vec![repo], fake_host());
    let cx = VisualTestContext::from_window(handle.into(), cx).into_mut();
    settle(cx);

    open_run_screen(cx);
    click(cx, "flow-run-start");
    pump_until_phase(cx, &page, &issue, "the run to be driven", |phase| {
        phase == Phase::Running
    });
    // The run's session writes its question while the engine is still
    // driving; the scan brings the card in before the person pauses it.
    seed_open_question(&issue);
    cx.executor()
        .advance_clock(store::POLL_INTERVAL + Duration::from_millis(1));
    settle(cx);
    assert!(
        cx.debug_bounds("flow-run-question").is_some(),
        "the seeded open question draws its card while the run is driven"
    );
    open_run_menu(cx);
    assert!(
        cx.debug_bounds("flow-run-pause").is_some(),
        "a driven run can be paused from the menu while its question waits"
    );

    click(cx, "flow-run-pause");
    pump_until_phase(cx, &page, &issue, "the run to pause", |phase| {
        phase == Phase::Paused
    });
    cx.executor()
        .advance_clock(store::POLL_INTERVAL + Duration::from_millis(1));
    settle(cx);

    assert!(
        cx.debug_bounds("flow-run-paused").is_some(),
        "the pause is visible instead of hidden behind the question card"
    );
    assert!(
        cx.debug_bounds("flow-run-question").is_some(),
        "the question card stays so the answer can be written"
    );
    assert!(
        cx.debug_bounds("flow-run-resume").is_some(),
        "a paused waiting run offers Resume"
    );
    open_run_menu(cx);
    assert!(
        cx.debug_bounds("flow-run-pause").is_none(),
        "Pause leaves the menu once the run is paused"
    );
    close_run_menu(cx);
    assert!(
        cx.debug_bounds("flow-answer-footer-paused").is_some(),
        "the footer says the answer is recorded while paused"
    );
    assert!(
        cx.debug_bounds("flow-answer-footer-waiting").is_none(),
        "the footer no longer promises that answering resumes the run"
    );

    click(cx, "flow-answer-yes");
    click(cx, "flow-answer-submit");
    let question = fs::read_to_string(issue.join("questions/01.md")).expect("question file");
    assert!(question.contains("answer: yes"), "{question}");
    assert!(question.contains("state: answered"), "{question}");
    assert_eq!(
        phase_of(cx, &page, &issue),
        Some(Phase::Paused),
        "the recorded answer leaves the pause in place for Resume"
    );

    // The scan closes the answered card; the pause and Resume remain.
    cx.executor()
        .advance_clock(store::POLL_INTERVAL + Duration::from_millis(1));
    settle(cx);
    assert!(
        cx.debug_bounds("flow-run-question").is_none(),
        "the answered question card leaves after the scan"
    );
    assert!(
        cx.debug_bounds("flow-run-paused").is_some(),
        "the paused state survives the card closing"
    );

    click(cx, "flow-run-resume");
    pump_until_phase(cx, &page, &issue, "the resumed run to finish", |phase| {
        phase == Phase::Done
    });

    stop_host(cx, &page);
    cleanup(home);
}

/// While the host is really in `Waiting`, the footer still says the answer
/// resumes the run, and the question owns the primary (no competing Resume).
#[gpui_kit::gpui::test]
fn a_waiting_question_keeps_the_resuming_footer(cx: &mut TestAppContext) {
    let _guard = hold_home();
    let home = scratch_home("waiting-footer");
    cx.update(gpui_kit::init);
    cx.update(theme::apply_kit_theme);

    let (repo, issue) = seed_repo(&home, "repo-a", true);
    let host = Arc::new(Host::with_factory(|context| {
        Ok(Box::new(WaitingDriver { context }) as Box<dyn Driver + Send>)
    }));
    let (handle, page) = open_app(cx, vec![repo], host);
    let cx = VisualTestContext::from_window(handle.into(), cx).into_mut();
    settle(cx);

    open_run_screen(cx);
    click(cx, "flow-run-start");
    pump_until_phase(
        cx,
        &page,
        &issue,
        "the run to wait on its question",
        |phase| phase == Phase::Waiting,
    );
    cx.executor()
        .advance_clock(store::POLL_INTERVAL + Duration::from_millis(1));
    settle(cx);
    assert!(
        cx.debug_bounds("flow-run-question").is_some(),
        "the question the engine waited on draws its card"
    );

    assert!(
        cx.debug_bounds("flow-answer-footer-waiting").is_some(),
        "a host in Waiting tells the person the answer resumes the run"
    );
    assert!(
        cx.debug_bounds("flow-answer-footer-paused").is_none(),
        "the paused footer is not shown for a waiting host"
    );
    assert!(
        cx.debug_bounds("flow-run-resume").is_none(),
        "the question card owns the primary while the run waits"
    );
    assert!(
        cx.debug_bounds("flow-run-paused").is_none(),
        "a waiting run is not paused"
    );

    click(cx, "flow-answer-yes");
    click(cx, "flow-answer-submit");
    pump_until_phase(cx, &page, &issue, "the answered run to finish", |phase| {
        phase == Phase::Done
    });
    let question = fs::read_to_string(issue.join("questions/01.md")).expect("question file");
    assert!(question.contains("state: answered"), "{question}");

    stop_host(cx, &page);
    cleanup(home);
}

#[gpui_kit::gpui::test]
fn a_driving_row_names_its_motion_and_two_driving_rows_do_not_collide(cx: &mut TestAppContext) {
    use gpui_kit::test::TestQueryExt as _;

    let _guard = hold_home();
    let home = scratch_home("row-a11y");
    cx.update(gpui_kit::init);
    cx.update(theme::apply_kit_theme);

    // The host drives one run per repository, so two rows in flight at once
    // are two repositories; the board shows both when no scope is picked.
    let (first_repo, first_issue) = seed_repo(&home, "repo-a", true);
    let (second_repo, second_issue) = seed_repo(&home, "repo-b", true);
    let (handle, page) = open_app(cx, vec![first_repo, second_repo], fake_host());
    let cx = VisualTestContext::from_window(handle.into(), cx).into_mut();
    settle(cx);

    open_run_screen(cx);
    click(cx, "flow-run-start");
    pump_until_phase(
        cx,
        &page,
        &first_issue,
        "the first run to be driven",
        Phase::is_driving,
    );
    click(cx, "flow-run-back");

    click(cx, "flow-card-repo-b-demo");
    click(cx, "flow-run-start");
    pump_until_phase(
        cx,
        &page,
        &second_issue,
        "the second run to be driven",
        Phase::is_driving,
    );
    click(cx, "flow-run-back");

    // Both rows carry the word and the running state, and each is its own
    // span: with the constant spinner id the two rows animated as one node
    // and no probe could address the second.
    let labels = cx.update(|window, _| {
        window
            .find_all_by_role(gpui::Role::Status)
            .into_iter()
            .filter(|element| element.label() == Some("Running"))
            .map(|element| element.bounds())
            .collect::<Vec<_>>()
    });
    assert_eq!(
        labels.len(),
        2,
        "each driving row carries its own named status span: {labels:?}"
    );
    assert_ne!(
        labels[0], labels[1],
        "the two named spans are two places in the frame"
    );

    stop_host(cx, &page);
    cleanup(home);
}
