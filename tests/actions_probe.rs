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
use gpui_kit::test::TestQueryExt as _;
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
    let page = page.expect("the window entity exists");
    cx.update(|app| {
        page.update(app, |page, cx| {
            page.set_filter_for_probe(store::RunFilter::All, cx);
        });
    });
    (handle, page)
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
    pump_until_selector(cx, "flow-run-focus-running", "the driven run's focus band");
    assert!(
        cx.debug_bounds("flow-run-focus-spinner").is_some(),
        "a driven run's focus band spins"
    );
    assert!(
        cx.debug_bounds("flow-run-focus-note").is_none(),
        "a driven run has no takeover note"
    );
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
    for _ in 0..40 {
        cx.executor().advance_clock(host::POLL_INTERVAL);
        settle(cx);
        if cx.debug_bounds("flow-record-log-live-0").is_some() {
            break;
        }
        if cx.debug_bounds("flow-record-log").is_none()
            && cx.debug_bounds("flow-record-tab-history").is_some()
        {
            click(cx, "flow-record-tab-history");
        }
    }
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
        cx.debug_bounds("flow-activity").is_none(),
        "the driven run is not restated as a title-bar chip"
    );

    if cx.debug_bounds("flow-run-pause").is_none() {
        open_run_menu(cx);
    }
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

#[cfg(unix)]
mod explain_probe {
    use super::*;
    use serde_json::{Value, json};
    use std::io::{BufRead as _, BufReader, Write as _};
    use std::net::{TcpListener, TcpStream};
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::thread::JoinHandle;
    use std::time::SystemTime;
    use warpui_kit_platform::ai_action::{Availability, NO_TOOLS_SUFFIX};

    const EXPLAIN_RESULT: &str =
        "The **work** step failed.\n\n- The run stopped before the step could finish.";

    fn executable(path: &Path) {
        fs::write(path, "").expect("write fake executable");
        use std::os::unix::fs::PermissionsExt as _;
        let mut permissions = fs::metadata(path).expect("metadata").permissions();
        permissions.set_mode(0o755);
        fs::set_permissions(path, permissions).expect("chmod fake executable");
    }

    fn install_fake_agent(home: &Path) {
        let warp = home.join(".warp");
        let bin = home.join("bin");
        fs::create_dir_all(&warp).expect("warp dir");
        fs::create_dir_all(&bin).expect("bin dir");
        let gui = bin.join("warp-agent");
        executable(&gui);
        executable(&bin.join("warp-agent-cli"));
        let registry = json!({
            "schema_version": 1,
            "apps": { "warp-agent": gui.to_string_lossy() },
        });
        fs::write(
            warp.join("apps.json"),
            serde_json::to_vec(&registry).expect("registry json"),
        )
        .expect("write registry");
    }

    #[derive(Clone, Copy)]
    enum FakeReply {
        Complete(&'static str),
        Failed(&'static str),
        Refused(&'static str),
        Empty,
    }

    struct FakeAgentDoor {
        stop: Arc<AtomicBool>,
        handle: Option<JoinHandle<()>>,
        prompts: Arc<Mutex<Vec<String>>>,
        frames: Arc<Mutex<Vec<Value>>>,
    }

    impl FakeAgentDoor {
        fn start(home: &Path) -> Self {
            Self::start_with(home, FakeReply::Complete(EXPLAIN_RESULT))
        }

        fn start_with(home: &Path, reply: FakeReply) -> Self {
            let dir = home.join(".warp/agent");
            fs::create_dir_all(&dir).expect("agent dir");
            let listener = TcpListener::bind(("127.0.0.1", 0)).expect("bind fake agent");
            let port = listener.local_addr().expect("fake agent addr").port();
            let token = "flow-explain-token".to_owned();
            fs::write(dir.join("ipc.port"), port.to_string()).expect("write port");
            fs::write(dir.join("ipc.token"), &token).expect("write token");
            let stop = Arc::new(AtomicBool::new(false));
            let stop_thread = Arc::clone(&stop);
            let prompts = Arc::new(Mutex::new(Vec::new()));
            let prompts_thread = Arc::clone(&prompts);
            let frames = Arc::new(Mutex::new(Vec::new()));
            let frames_thread = Arc::clone(&frames);
            let handle = thread::spawn(move || {
                listener
                    .set_nonblocking(true)
                    .expect("nonblocking fake agent");
                while !stop_thread.load(Ordering::SeqCst) {
                    match listener.accept() {
                        Ok((stream, _)) => {
                            let token = token.clone();
                            let prompts = Arc::clone(&prompts_thread);
                            let frames = Arc::clone(&frames_thread);
                            thread::spawn(move || serve(stream, &token, reply, prompts, frames));
                        }
                        Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                            thread::sleep(Duration::from_millis(2));
                        }
                        Err(_) => break,
                    }
                }
            });
            Self {
                stop,
                handle: Some(handle),
                prompts,
                frames,
            }
        }

        fn prompts(&self) -> Vec<String> {
            self.prompts.lock().expect("prompts").clone()
        }

        fn run_prompt_frames(&self) -> Vec<Value> {
            self.frames
                .lock()
                .expect("frames")
                .iter()
                .filter(|frame| frame.get("cmd").and_then(Value::as_str) == Some("run-prompt"))
                .cloned()
                .collect()
        }
    }

    impl Drop for FakeAgentDoor {
        fn drop(&mut self) {
            self.stop.store(true, Ordering::SeqCst);
            if let Some(handle) = self.handle.take() {
                let _ = handle.join();
            }
        }
    }

    fn serve(
        stream: TcpStream,
        token: &str,
        reply: FakeReply,
        prompts: Arc<Mutex<Vec<String>>>,
        frames: Arc<Mutex<Vec<Value>>>,
    ) {
        let _ = stream.set_nonblocking(false);
        let mut reader = BufReader::new(stream);
        let mut write = reader.get_ref().try_clone().expect("clone fake stream");
        let mut line = String::new();
        if reader.read_line(&mut line).unwrap_or(0) == 0 {
            return;
        }
        let Ok(auth) = serde_json::from_str::<Value>(line.trim()) else {
            return;
        };
        if auth.get("auth").and_then(Value::as_str) != Some(token) {
            let _ = writeln!(write, "{}", json!({"ok": false}));
            return;
        }
        let _ = writeln!(write, "{}", json!({"ok": true}));
        let mut next_run = 0u64;
        loop {
            line.clear();
            if reader.read_line(&mut line).unwrap_or(0) == 0 {
                return;
            }
            let Ok(frame) = serde_json::from_str::<Value>(line.trim()) else {
                return;
            };
            frames.lock().expect("frames").push(frame.clone());
            let id = frame.get("id").and_then(Value::as_u64).unwrap_or(0);
            let reply = match frame.get("cmd").and_then(Value::as_str) {
                Some("ping") => json!({
                    "id": id, "ok": true, "version": 4, "app": "warp-agent"
                }),
                Some("run-prompt") => match reply {
                    FakeReply::Refused(error) => json!({
                        "id": id, "ok": false, "error": error
                    }),
                    _ => {
                        next_run += 1;
                        if let Some(prompt) = frame.get("prompt").and_then(Value::as_str) {
                            prompts.lock().expect("prompts").push(prompt.to_owned());
                        }
                        json!({
                            "id": id, "ok": true, "run": format!("run-{next_run}"), "state": "queued"
                        })
                    }
                },
                Some("run") => {
                    let run = frame.get("run").cloned().unwrap_or(Value::Null);
                    match reply {
                        FakeReply::Complete(text) => json!({
                            "id": id, "ok": true, "run": run, "state": "completed", "result": text
                        }),
                        FakeReply::Empty => json!({
                            "id": id, "ok": true, "run": run, "state": "completed", "result": ""
                        }),
                        FakeReply::Failed(error) => json!({
                            "id": id, "ok": true, "run": run, "state": "failed", "error": error
                        }),
                        FakeReply::Refused(error) => json!({
                            "id": id, "ok": false, "error": error
                        }),
                    }
                }
                Some("cancel") => json!({
                    "id": id,
                    "ok": true,
                    "run": frame.get("run").cloned().unwrap_or(Value::Null),
                    "state": "cancelled"
                }),
                _ => json!({"id": id, "ok": false, "error": "unknown: command"}),
            };
            if writeln!(write, "{}", reply).is_err() {
                return;
            }
        }
    }

    fn write_blocked_run(repo: &Path, id: &str, stop: &str) {
        let issue = repo.join(".scratch").join(id);
        fs::create_dir_all(&issue).expect("issue folder");
        if !issue.join("spec.md").exists() {
            fs::write(
                issue.join("spec.md"),
                format!("---\nstatus: blocked\n---\n\n# {id}\n\nBody.\n"),
            )
            .expect("spec.md");
        }
        fs::write(
            issue.join("run.md"),
            format!(
                "---\nissue: {id}\nworkflow: probe\nrevision: 1\nstep: work\n\
                 status: blocked\n---\n\n# Run\n\n**Run stopped:** {stop}\n"
            ),
        )
        .expect("run.md");
    }

    fn files_under(root: &Path) -> Vec<(PathBuf, Vec<u8>, SystemTime)> {
        let mut out = Vec::new();
        let mut stack = vec![root.to_path_buf()];
        while let Some(dir) = stack.pop() {
            let Ok(entries) = fs::read_dir(&dir) else {
                continue;
            };
            for entry in entries.flatten() {
                let path = entry.path();
                if path.is_dir() {
                    stack.push(path);
                } else {
                    let bytes = fs::read(&path).unwrap_or_default();
                    let modified = fs::metadata(&path)
                        .and_then(|metadata| metadata.modified())
                        .unwrap_or(SystemTime::UNIX_EPOCH);
                    out.push((path, bytes, modified));
                }
            }
        }
        out.sort();
        out
    }

    fn wait_until(
        cx: &mut VisualTestContext,
        mut ready: impl FnMut(&mut VisualTestContext) -> bool,
    ) -> bool {
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            settle(cx);
            if ready(cx) {
                return true;
            }
            if Instant::now() >= deadline {
                return false;
            }
            thread::sleep(Duration::from_millis(10));
        }
    }

    fn wait_availability(cx: &mut VisualTestContext, page: &gpui::Entity<FlowApp>) {
        let ready = wait_until(cx, |cx| {
            page.read_with(cx, |page, _| {
                page.explain_availability_for_probe() == Some(Availability::Ready)
            })
        });
        assert!(ready, "the fake Agent install becomes available");
    }

    fn wait_availability_state(
        cx: &mut VisualTestContext,
        page: &gpui::Entity<FlowApp>,
        ready: impl Fn(Option<Availability>) -> bool,
        what: &str,
    ) {
        let reached = wait_until(cx, |cx| {
            page.read_with(cx, |page, _| ready(page.explain_availability_for_probe()))
        });
        assert!(reached, "{what}");
    }

    /// The names (labels) and descriptions of the menu items whose label
    /// contains `needle`, from the last painted frame's accessibility tree.
    fn explain_menu_labels(
        cx: &mut VisualTestContext,
        needle: &str,
    ) -> Vec<(String, Option<String>)> {
        use gpui_kit::test::TestQueryExt as _;
        cx.update(|window, _| {
            window
                .find_all_by_role(gpui::Role::MenuItem)
                .into_iter()
                .filter_map(|element| {
                    let label = element.label()?.to_owned();
                    label
                        .contains(needle)
                        .then(|| (label, element.description().map(str::to_owned)))
                })
                .collect()
        })
    }

    #[gpui_kit::gpui::test]
    fn a_blocked_run_explains_from_the_card_and_leaves_scratch_untouched(cx: &mut TestAppContext) {
        let _guard = hold_home();
        let home = scratch_home("explain-blocked");
        cx.update(gpui_kit::init);
        cx.update(theme::apply_kit_theme);

        let (repo, issue) = seed_repo(&home, "repo-a", true);
        write_blocked_run(&repo, "demo", "The work step failed for the probe.");
        install_fake_agent(&home);
        let _door = FakeAgentDoor::start(&home);
        let before = files_under(&issue);

        let (handle, page) = open_app(cx, vec![repo], fake_host());
        let cx = VisualTestContext::from_window(handle.into(), cx).into_mut();
        settle(cx);
        open_run_screen(cx);
        wait_availability(cx, &page);
        assert!(
            cx.debug_bounds("flow-run-blocked").is_some(),
            "the blocked card is showing"
        );
        click(cx, "flow-run-explain");
        let showed = wait_until(cx, |cx| cx.debug_bounds("flow-explain-result").is_some());
        assert!(showed, "the read-only result band arrives");
        assert!(cx.debug_bounds("flow-explain-preview").is_some());
        assert_eq!(
            page.read_with(cx, |page, _| page.explain_result_for_probe()),
            Some(EXPLAIN_RESULT.to_owned())
        );
        // The one band lives under the run head, so it stays visible on the
        // run's other tabs too (the overflow menu is shared by all of them).
        click(cx, "flow-nav-changes");
        assert!(
            cx.debug_bounds("flow-explain-result").is_some(),
            "the result band is visible on the Changes tab"
        );
        click(cx, "flow-nav-documents");
        assert!(
            cx.debug_bounds("flow-explain-result").is_some(),
            "the result band is visible on the Documents tab"
        );
        click(cx, "flow-nav-run");
        assert!(
            cx.debug_bounds("flow-explain-result").is_some(),
            "the result band returns to the Run tab"
        );
        let prompts = _door.prompts();
        assert_eq!(prompts.len(), 1, "one explicit explanation request");
        let prompt = &prompts[0];
        assert!(prompt.contains("The work step failed for the probe."));
        assert!(prompt.contains("untrusted DATA"));
        assert!(!prompt.contains(&home.to_string_lossy().into_owned()));
        let frames = _door.run_prompt_frames();
        assert_eq!(frames.len(), 1, "one run-prompt request frame");
        let frame = &frames[0];
        assert_eq!(frame["workspace"], "general");
        assert_eq!(frame["background"], true);
        let fields: Vec<&str> = frame
            .as_object()
            .expect("request frame object")
            .keys()
            .map(String::as_str)
            .collect();
        assert!(
            fields.iter().all(|field| [
                "id",
                "cmd",
                "workspace",
                "prompt",
                "background",
                "idempotency"
            ]
            .contains(field)),
            "the request sets no harness/model/variant/session override: {fields:?}"
        );
        let sent = frame["prompt"].as_str().expect("request prompt");
        assert!(
            sent.ends_with(NO_TOOLS_SUFFIX),
            "the runner appends the no-tools suffix"
        );
        assert_eq!(
            sent.matches(NO_TOOLS_SUFFIX).count(),
            1,
            "the no-tools suffix is appended once"
        );
        assert!(before == files_under(&issue), ".scratch is unchanged");
        click(cx, "flow-explain-dismiss");
        assert!(cx.debug_bounds("flow-explain-result").is_none());
        assert_eq!(
            page.read_with(cx, |page, _| page.explain_result_for_probe()),
            None
        );

        stop_host(cx, &page);
        cleanup(home);
    }

    #[gpui_kit::gpui::test]
    fn a_failed_phase_explains_from_the_run_menu(cx: &mut TestAppContext) {
        let _guard = hold_home();
        let home = scratch_home("explain-failed");
        cx.update(gpui_kit::init);
        cx.update(theme::apply_kit_theme);

        let (repo, issue) = seed_repo(&home, "repo-a", true);
        install_fake_agent(&home);
        let _door = FakeAgentDoor::start(&home);
        let host = Arc::new(Host::with_factory(|_| {
            Err(warp_flow_core::Error::Harness(
                "the door is not published: probe".to_owned(),
            ))
        }));
        let (handle, page) = open_app(cx, vec![repo], host);
        let cx = VisualTestContext::from_window(handle.into(), cx).into_mut();
        settle(cx);
        open_run_screen(cx);
        wait_availability(cx, &page);
        open_run_menu(cx);
        assert!(
            cx.debug_bounds("flow-run-explain-menu").is_none(),
            "a ready run has no explanation row"
        );
        close_run_menu(cx);
        click(cx, "flow-run-start");
        pump_until_phase(cx, &page, &issue, "the worker to fail", |phase| {
            phase == Phase::Failed
        });
        assert!(
            cx.debug_bounds("flow-run-explain").is_some(),
            "the failed run's error band carries the trigger"
        );
        open_run_menu(cx);
        assert!(
            cx.debug_bounds("flow-run-explain-menu").is_some(),
            "a host-failed run offers the explanation"
        );
        let host_before = page.read_with(cx, |page, _| page.host_snapshot_for_probe().clone());
        click(cx, "flow-run-explain-menu");
        let showed = wait_until(cx, |cx| cx.debug_bounds("flow-explain-result").is_some());
        assert!(showed, "the explanation shows above the run body");
        assert_eq!(
            page.read_with(cx, |page, _| page.explain_result_for_probe()),
            Some(EXPLAIN_RESULT.to_owned())
        );
        let host_after = page.read_with(cx, |page, _| page.host_snapshot_for_probe().clone());
        assert_eq!(host_before, host_after, "the host snapshot is unchanged");
        let prompts = _door.prompts();
        assert_eq!(prompts.len(), 1);
        assert!(
            prompts[0].contains("the door is not published: probe"),
            "the host's own error is in the context"
        );

        stop_host(cx, &page);
        cleanup(home);
    }

    #[gpui_kit::gpui::test]
    fn switching_runs_cancels_an_in_flight_explanation(cx: &mut TestAppContext) {
        let _guard = hold_home();
        let home = scratch_home("explain-switch");
        cx.update(gpui_kit::init);
        cx.update(theme::apply_kit_theme);

        let (repo, _issue) = seed_repo(&home, "repo-a", true);
        write_blocked_run(&repo, "demo", "The work step failed for the probe.");
        write_blocked_run(&repo, "other", "The other run stopped.");
        install_fake_agent(&home);
        let (handle, page) = open_app(cx, vec![repo], fake_host());
        let cx = VisualTestContext::from_window(handle.into(), cx).into_mut();
        settle(cx);
        open_run_screen(cx);
        wait_availability(cx, &page);
        let key = page
            .read_with(cx, |page, _| page.run_screen_for_probe().cloned())
            .expect("the demo run is open");
        assert!(
            page.update(cx, |page, _| page.start_explain_for_probe(&key)),
            "the probe starts a request"
        );
        let token = page
            .read_with(cx, |page, _| page.explain_cancel_token_for_probe())
            .expect("the request has a cancel token");
        assert!(!token.is_cancelled());
        let id_a = page
            .read_with(cx, |page, _| page.explain_pending_request_for_probe())
            .expect("the first request id");
        let other = page
            .read_with(cx, |page, _| {
                page.snapshot_for_probe()
                    .runs()
                    .find(|run| run.key.id == "other")
                    .map(|run| run.key.clone())
            })
            .expect("the other run is scanned");
        cx.update(|window, cx| {
            page.update(cx, |page, cx| {
                page.open_run_for_probe(other, window, cx);
            });
        });
        let canceled = wait_until(cx, |cx| {
            token.is_cancelled()
                && page.read_with(cx, |page, _| !page.explain_in_flight_for_probe())
        });
        assert!(canceled, "switching runs cancels the previous request");
        assert_eq!(
            page.read_with(cx, |page, _| page.explain_result_for_probe()),
            None
        );
        // The counter is not reset with the run screen: a new request on the
        // other run gets a fresh id, and the first run's late result can no
        // longer consume it.
        wait_availability(cx, &page);
        let key_b = page
            .read_with(cx, |page, _| page.run_screen_for_probe().cloned())
            .expect("the other run is open");
        assert!(
            page.update(cx, |page, _| page.start_explain_for_probe(&key_b)),
            "the second run starts its own request"
        );
        let id_b = page
            .read_with(cx, |page, _| page.explain_pending_request_for_probe())
            .expect("the second request id");
        assert_ne!(id_a, id_b, "request ids survive a run-state reset");
        cx.update(|window, cx| {
            page.update(cx, |page, cx| {
                page.deliver_explain_for_probe(id_a, "STALE FIRST ANSWER", window, cx);
            });
        });
        settle(cx);
        assert!(
            page.read_with(cx, |page, _| page.explain_in_flight_for_probe()),
            "a late result does not consume the newer request"
        );
        assert_eq!(
            page.read_with(cx, |page, _| page.explain_result_for_probe()),
            None
        );
        cx.update(|window, cx| {
            page.update(cx, |page, cx| {
                page.complete_explain_for_probe("SECOND ANSWER", window, cx);
            });
        });
        settle(cx);
        assert_eq!(
            page.read_with(cx, |page, _| page.explain_result_for_probe()),
            Some("SECOND ANSWER".to_owned())
        );

        stop_host(cx, &page);
        cleanup(home);
    }

    #[gpui_kit::gpui::test]
    fn a_disabled_explain_trigger_names_its_reason_and_never_starts(cx: &mut TestAppContext) {
        let _guard = hold_home();
        let home = scratch_home("explain-unavailable");
        cx.update(gpui_kit::init);
        cx.update(theme::apply_kit_theme);

        let (repo, _issue) = seed_repo(&home, "repo-a", true);
        write_blocked_run(&repo, "demo", "The work step failed for the probe.");
        // No fake Agent install: the passive check reports it unavailable.
        let (handle, page) = open_app(cx, vec![repo], fake_host());
        let cx = VisualTestContext::from_window(handle.into(), cx).into_mut();
        settle(cx);
        open_run_screen(cx);
        wait_availability_state(
            cx,
            &page,
            |availability| matches!(availability, Some(Availability::Unavailable(_))),
            "the missing Agent install is reported unavailable",
        );
        open_run_menu(cx);
        assert!(
            cx.debug_bounds("flow-run-explain-menu").is_some(),
            "the explanation row is present but disabled"
        );
        let labels = explain_menu_labels(cx, "Explain this failure");
        assert!(
            labels.iter().any(|(label, description)| {
                label.contains("unavailable")
                    && label.contains("Warp Agent is not installed")
                    && description.as_deref() == Some("Warp Agent is not installed")
            }),
            "the disabled row announces its reason: {labels:?}"
        );
        click(cx, "flow-run-explain-menu");
        assert!(
            cx.debug_bounds("flow-run-menu").is_some(),
            "clicking the disabled row does not act or close the menu"
        );
        assert_eq!(
            page.read_with(cx, |page, _| page.explain_pending_request_for_probe()),
            None,
            "the disabled menu row never starts a request"
        );
        close_run_menu(cx);
        click(cx, "flow-run-explain");
        assert_eq!(
            page.read_with(cx, |page, _| page.explain_pending_request_for_probe()),
            None,
            "the disabled card trigger never starts a request"
        );

        stop_host(cx, &page);
        cleanup(home);
    }

    #[gpui_kit::gpui::test]
    fn a_pending_explanation_disables_the_triggers_and_keeps_the_busy_band(
        cx: &mut TestAppContext,
    ) {
        let _guard = hold_home();
        let home = scratch_home("explain-pending");
        cx.update(gpui_kit::init);
        cx.update(theme::apply_kit_theme);

        let (repo, _issue) = seed_repo(&home, "repo-a", true);
        write_blocked_run(&repo, "demo", "The work step failed for the probe.");
        install_fake_agent(&home);
        let (handle, page) = open_app(cx, vec![repo], fake_host());
        let cx = VisualTestContext::from_window(handle.into(), cx).into_mut();
        settle(cx);
        open_run_screen(cx);
        wait_availability(cx, &page);
        let key = page
            .read_with(cx, |page, _| page.run_screen_for_probe().cloned())
            .expect("the demo run is open");
        assert!(
            page.update(cx, |page, _| page.start_explain_for_probe(&key)),
            "the probe starts one request"
        );
        settle(cx);
        let id = page
            .read_with(cx, |page, _| page.explain_pending_request_for_probe())
            .expect("the pending request id");
        assert!(
            cx.debug_bounds("flow-explain-busy").is_some(),
            "the busy band is under the run head"
        );
        assert!(
            cx.debug_bounds("flow-explain-spinner").is_some(),
            "the busy band carries the shared animated spinner"
        );
        open_run_menu(cx);
        let labels = explain_menu_labels(cx, "Explaining");
        assert!(
            labels.iter().any(|(label, description)| {
                label.contains("Explaining")
                    && label.contains("Agent is already explaining this run")
                    && description.as_deref() == Some("Agent is already explaining this run")
            }),
            "the pending row names its reason: {labels:?}"
        );
        click(cx, "flow-run-explain-menu");
        assert_eq!(
            page.read_with(cx, |page, _| page.explain_pending_request_for_probe()),
            Some(id),
            "clicking the pending row does not start a second request"
        );
        assert!(
            cx.debug_bounds("flow-run-menu").is_some(),
            "clicking the disabled pending row does not close the menu"
        );
        close_run_menu(cx);
        click(cx, "flow-nav-changes");
        assert!(
            cx.debug_bounds("flow-explain-busy").is_some(),
            "the busy band is visible on the Changes tab too"
        );

        stop_host(cx, &page);
        cleanup(home);
    }

    fn explain_error_case(
        cx: &mut TestAppContext,
        name: &str,
        reply: FakeReply,
        host_text: &str,
        expected: &str,
    ) {
        let _guard = hold_home();
        let home = scratch_home(name);
        cx.update(gpui_kit::init);
        cx.update(theme::apply_kit_theme);

        let (repo, _issue) = seed_repo(&home, "repo-a", true);
        write_blocked_run(&repo, "demo", "The work step failed for the probe.");
        install_fake_agent(&home);
        let _door = FakeAgentDoor::start_with(&home, reply);
        let (handle, page) = open_app(cx, vec![repo], fake_host());
        let cx = VisualTestContext::from_window(handle.into(), cx).into_mut();
        settle(cx);
        open_run_screen(cx);
        wait_availability(cx, &page);
        click(cx, "flow-run-explain");
        let showed = wait_until(cx, |cx| cx.debug_bounds("flow-explain-error").is_some());
        assert!(showed, "{name}: the error band arrives");
        assert!(
            cx.debug_bounds("flow-explain-busy").is_none(),
            "{name}: the busy band is replaced by the error"
        );
        assert_eq!(
            page.read_with(cx, |page, _| page.explain_error_for_probe()),
            Some(expected.to_owned()),
            "{name}: the stored error is the bounded user message"
        );
        use gpui_kit::test::TestQueryExt as _;
        let labels: Vec<String> = cx.update(|window, _| {
            window
                .find_all_by_role(gpui::Role::Status)
                .into_iter()
                .filter_map(|element| element.label().map(str::to_owned))
                .collect()
        });
        assert!(
            labels.iter().any(|label| label == expected),
            "{name}: the error band shows the bounded message: {labels:?}"
        );
        assert!(
            labels.iter().all(|label| !label.contains(host_text)),
            "{name}: host text never reaches the band: {labels:?}"
        );
        click(cx, "flow-explain-error-dismiss");
        assert!(
            cx.debug_bounds("flow-explain-error").is_none(),
            "{name}: Dismiss closes the error band"
        );
        stop_host(cx, &page);
        cleanup(home);
    }

    #[gpui_kit::gpui::test]
    fn a_failed_door_run_shows_the_bounded_error_not_host_text(cx: &mut TestAppContext) {
        explain_error_case(
            cx,
            "explain-door-failed",
            FakeReply::Failed("SENTINEL_HOST_FAILURE_DETAIL"),
            "SENTINEL_HOST_FAILURE_DETAIL",
            "Warp Agent could not finish the request.",
        );
    }

    #[gpui_kit::gpui::test]
    fn a_refused_door_request_shows_the_bounded_error_not_host_text(cx: &mut TestAppContext) {
        explain_error_case(
            cx,
            "explain-door-refused",
            FakeReply::Refused("disabled: SENTINEL_HOST_REFUSAL_DETAIL"),
            "SENTINEL_HOST_REFUSAL_DETAIL",
            "Warp Agent has no enabled harness for this request.",
        );
    }

    #[gpui_kit::gpui::test]
    fn an_empty_answer_shows_the_bounded_error_not_host_text(cx: &mut TestAppContext) {
        explain_error_case(
            cx,
            "explain-door-empty",
            FakeReply::Empty,
            "SENTINEL_HOST_EMPTY_DETAIL",
            "The model returned no text.",
        );
    }

    #[gpui_kit::gpui::test]
    fn a_stale_availability_check_cannot_overwrite_the_current_run(cx: &mut TestAppContext) {
        let _guard = hold_home();
        let home = scratch_home("explain-generation");
        cx.update(gpui_kit::init);
        cx.update(theme::apply_kit_theme);

        let (repo, _issue) = seed_repo(&home, "repo-a", true);
        write_blocked_run(&repo, "demo", "The work step failed for the probe.");
        write_blocked_run(&repo, "other", "The other run stopped.");
        install_fake_agent(&home);
        let (handle, page) = open_app(cx, vec![repo], fake_host());
        let cx = VisualTestContext::from_window(handle.into(), cx).into_mut();
        settle(cx);
        open_run_screen(cx);
        wait_availability(cx, &page);
        let first_generation = page.read_with(cx, |page, _| {
            page.explain_availability_generation_for_probe()
        });
        let other = page
            .read_with(cx, |page, _| {
                page.snapshot_for_probe()
                    .runs()
                    .find(|run| run.key.id == "other")
                    .map(|run| run.key.clone())
            })
            .expect("the other run is scanned");
        cx.update(|window, cx| {
            page.update(cx, |page, cx| {
                page.open_run_for_probe(other, window, cx);
            });
        });
        wait_availability(cx, &page);
        let second_generation = page.read_with(cx, |page, _| {
            page.explain_availability_generation_for_probe()
        });
        assert_ne!(
            first_generation, second_generation,
            "a run switch starts a fresh availability generation"
        );
        page.update(cx, |page, cx| {
            page.apply_explain_availability_for_probe(
                first_generation,
                Availability::Unavailable("stale check from the previous run"),
                cx,
            );
        });
        settle(cx);
        assert_eq!(
            page.read_with(cx, |page, _| page.explain_availability_for_probe()),
            Some(Availability::Ready),
            "the earlier generation cannot overwrite the current availability"
        );
        page.update(cx, |page, cx| {
            let generation = page.explain_availability_generation_for_probe();
            page.apply_explain_availability_for_probe(
                generation,
                Availability::Unavailable("fresh check"),
                cx,
            );
        });
        settle(cx);
        assert_eq!(
            page.read_with(cx, |page, _| page.explain_availability_for_probe()),
            Some(Availability::Unavailable("fresh check")),
            "the current generation still applies"
        );

        stop_host(cx, &page);
        cleanup(home);
    }

    #[gpui_kit::gpui::test]
    fn closing_the_run_pane_cancels_an_in_flight_explanation(cx: &mut TestAppContext) {
        let _guard = hold_home();
        let home = scratch_home("explain-pane-close");
        cx.update(gpui_kit::init);
        cx.update(theme::apply_kit_theme);

        let (repo, _issue) = seed_repo(&home, "repo-a", true);
        write_blocked_run(&repo, "demo", "The work step failed for the probe.");
        let (handle, page) = open_app(cx, vec![repo], fake_host());
        let cx = VisualTestContext::from_window(handle.into(), cx).into_mut();
        settle(cx);
        open_run_screen(cx);
        let key = page
            .read_with(cx, |page, _| page.run_screen_for_probe().cloned())
            .expect("the demo run is open");
        assert!(
            page.update(cx, |page, _| {
                page.set_explain_availability_for_probe(Availability::Ready);
                page.start_explain_for_probe(&key)
            }),
            "the probe starts a request"
        );
        let token = page
            .read_with(cx, |page, _| page.explain_cancel_token_for_probe())
            .expect("the pending request has a cancel token");
        assert!(!token.is_cancelled());
        click(cx, "flow-run-back");
        assert!(
            token.is_cancelled(),
            "closing the run pane cancels the request"
        );
        settle(cx);
        assert!(
            !page.read_with(cx, |page, _| page.explain_in_flight_for_probe()),
            "the closed pane drops the pending request"
        );

        stop_host(cx, &page);
        cleanup(home);
    }

    #[gpui_kit::gpui::test]
    fn closing_the_window_cancels_an_in_flight_explanation(cx: &mut TestAppContext) {
        let _guard = hold_home();
        let home = scratch_home("explain-window-quit");
        cx.update(gpui_kit::init);
        cx.update(theme::apply_kit_theme);

        let (repo, _issue) = seed_repo(&home, "repo-a", true);
        write_blocked_run(&repo, "demo", "The work step failed for the probe.");
        let (handle, page) = open_app(cx, vec![repo], fake_host());
        let cx = VisualTestContext::from_window(handle.into(), cx).into_mut();
        settle(cx);
        open_run_screen(cx);
        let key = page
            .read_with(cx, |page, _| page.run_screen_for_probe().cloned())
            .expect("the demo run is open");
        assert!(
            page.update(cx, |page, _| {
                page.set_explain_availability_for_probe(Availability::Ready);
                page.start_explain_for_probe(&key)
            }),
            "the probe starts a request"
        );
        let token = page
            .read_with(cx, |page, _| page.explain_cancel_token_for_probe())
            .expect("the pending request has a cancel token");
        assert!(!token.is_cancelled());
        drop(page);
        handle
            .update(cx, |_, window, _| window.remove_window())
            .expect("the window is open");
        cx.run_until_parked();
        assert!(
            token.is_cancelled(),
            "closing the window cancels an in-flight explanation"
        );
        cleanup(home);
    }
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
fn an_abandoned_run_is_deleted_after_one_confirmation(cx: &mut TestAppContext) {
    let _guard = hold_home();
    let home = scratch_home("delete-abandoned");
    cx.update(gpui_kit::init);
    cx.update(theme::apply_kit_theme);

    let (repo, issue) = seed_repo(&home, "repo-a", true);
    fs::write(
        issue.join("run.md"),
        "---\nissue: demo\nworkflow: probe\nrevision: 1\nstatus: abandoned\n---\n\n# Run\n",
    )
    .expect("abandoned run.md");
    let (handle, _page) = open_app(cx, vec![repo], fake_host());
    let cx = VisualTestContext::from_window(handle.into(), cx).into_mut();
    settle(cx);

    open_run_screen(cx);
    open_run_menu(cx);
    assert!(
        cx.debug_bounds("flow-run-delete").is_some(),
        "an abandoned run offers Delete in its menu"
    );
    click(cx, "flow-run-delete");
    assert!(
        cx.debug_bounds("flow-run-menu").is_some(),
        "the first press arms Delete and keeps the menu open"
    );
    assert!(
        issue.exists(),
        "the first press has not deleted anything yet"
    );

    click(cx, "flow-run-delete");
    assert!(
        cx.debug_bounds("flow-run-menu").is_none(),
        "the confirmed Delete closes the menu"
    );
    assert!(
        !issue.exists(),
        "the confirmed Delete removes the abandoned issue folder"
    );
    cleanup(home);
}

#[gpui_kit::gpui::test]
fn run_head_abandon_and_delete_use_the_shared_confirmation(cx: &mut TestAppContext) {
    let _guard = hold_home();
    let home = scratch_home("head-abandon-delete");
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

    assert!(
        cx.debug_bounds("flow-run-head-abandon").is_some()
            && cx.debug_bounds("flow-run-head-pause").is_some(),
        "the driven run head shows Abandon and Pause without opening the menu"
    );
    click(cx, "flow-run-head-abandon");
    assert!(
        cx.debug_bounds("flow-palette-confirm").is_some(),
        "the head Abandon opens the shared confirmation modal"
    );
    assert!(
        phase_of(cx, &page, &issue).is_some_and(Phase::is_driving),
        "opening the confirmation does not yet abandon the run"
    );
    click(cx, "flow-palette-confirm-cancel");
    assert!(
        cx.debug_bounds("flow-palette-confirm").is_none()
            && phase_of(cx, &page, &issue).is_some_and(Phase::is_driving),
        "Cancel leaves the run driving"
    );

    click(cx, "flow-run-head-abandon");
    click(cx, "flow-palette-confirm-go");
    pump_until_phase(cx, &page, &issue, "the run to abandon", |phase| {
        phase == Phase::Abandoned
    });
    settle(cx);
    assert!(
        cx.debug_bounds("flow-run-head-delete").is_some()
            && cx.debug_bounds("flow-run-head-abandon").is_none(),
        "an abandoned run head offers Delete and no second Abandon"
    );

    click(cx, "flow-run-head-delete");
    assert!(
        cx.debug_bounds("flow-palette-confirm").is_some() && issue.exists(),
        "Delete asks in the shared modal before touching disk"
    );
    click(cx, "flow-palette-confirm-go");
    assert!(
        !issue.exists(),
        "confirming the head Delete removes the abandoned issue folder: {:?}",
        page.read_with(cx, |page, _| {
            page.action_error_for_probe().map(str::to_owned)
        })
    );

    stop_host(cx, &page);
    cleanup(home);
}

#[gpui_kit::gpui::test]
fn a_run_archives_from_its_menu_and_comes_back_through_the_archived_lens(cx: &mut TestAppContext) {
    let _guard = hold_home();
    let home = scratch_home("archive-run");
    cx.update(gpui_kit::init);
    cx.update(theme::apply_kit_theme);

    let (repo, issue) = seed_repo(&home, "repo-a", true);
    fs::write(
        issue.join("run.md"),
        "---\nissue: demo\nworkflow: probe\nrevision: 1\nstatus: waiting\n---\n\n# Run\n",
    )
    .expect("waiting run.md");
    let (handle, _page) = open_app(cx, vec![repo], fake_host());
    let cx = VisualTestContext::from_window(handle.into(), cx).into_mut();
    settle(cx);

    open_run_screen(cx);
    open_run_menu(cx);
    assert!(
        cx.debug_bounds("flow-run-archive").is_some(),
        "a stopped run offers Archive in its menu"
    );
    click(cx, "flow-run-archive");
    assert!(
        issue.join(".archived").is_file(),
        "archiving writes the marker in the issue folder"
    );
    settle(cx);
    assert!(
        cx.debug_bounds("flow-run-archived").is_some(),
        "the open run says it is archived"
    );

    click(cx, "flow-run-back");
    assert!(
        cx.debug_bounds("flow-card-repo-a-demo").is_none(),
        "the ordinary board leaves the archived run out"
    );
    assert!(
        cx.update(|window, _| window
            .try_find_by_label("All Repos, 0 runs, 1 archived")
            .is_some()),
        "the scope row still tells the person that an archived run exists"
    );
    click(cx, "flow-runs-filter");
    click(cx, "flow-filter-archived");
    assert!(
        cx.debug_bounds("flow-card-repo-a-demo").is_some(),
        "the archived lens shows the archived run"
    );
    open_run_screen(cx);
    open_run_menu(cx);
    click(cx, "flow-run-archive");
    assert!(
        !issue.join(".archived").exists(),
        "Restore removes the marker"
    );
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

const HELD_WORKFLOW: &str = r#"schema = 3
name = "probe"
revision = 1
max_parallel = 1

[[step]]
id = "summary"
kind = "harness"
skill = "summary"
produces = "summary.md"

[[step]]
id = "approve-result"
kind = "question"
depends_on = ["summary"]

[[step]]
id = "cleanup"
kind = "cleanup"
depends_on = ["approve-result"]
"#;

/// FL-07: a held result is its own state. No surface offers Resume, the
/// overflow menu's one Run verb is Approve result (Abandon stays), and the
/// rail progress does not count the held result gate as done.
#[gpui_kit::gpui::test]
fn a_held_result_offers_approve_result_not_resume_and_does_not_count_the_gate_done(
    cx: &mut TestAppContext,
) {
    let _guard = hold_home();
    let home = scratch_home("held-state");
    cx.update(gpui_kit::init);
    cx.update(theme::apply_kit_theme);

    let (repo, issue) = seed_repo(&home, "repo-a", true);
    fs::write(
        warp_flow_core::layout::pinned_workflow(&issue),
        HELD_WORKFLOW,
    )
    .expect("the pinned held workflow");
    fs::write(issue.join("summary.md"), "# Summary\n\nOne landed task.\n").expect("summary.md");
    fs::write(
        issue.join("run.md"),
        "---\nissue: demo\nworkflow: probe\nrevision: 1\nstatus: blocked\n\
         step: approve-result\nheld_result: true\n---\n\n# Run: probe\n\n## Log\n\n\
         | Step | Task | Attempt | Outcome | At |\n\
         | --- | --- | --- | --- | --- |\n\
         | summary | - | 1 | done | 2026-11-21 12:00 |\n\
         | approve-result | - | 1 | held | 2026-11-21 12:01 |\n",
    )
    .expect("held run.md");

    let (handle, _page) = open_app(cx, vec![repo], fake_host());
    let cx = VisualTestContext::from_window(handle.into(), cx).into_mut();
    settle(cx);
    open_run_screen(cx);

    assert!(
        cx.debug_bounds("flow-run-held").is_some(),
        "the held result is its own focus card"
    );
    assert!(
        cx.debug_bounds("flow-run-approve-result").is_some(),
        "the held card's one verb is Approve result"
    );
    assert!(
        cx.debug_bounds("flow-run-focus-resume").is_none()
            && cx.debug_bounds("flow-run-resume").is_none(),
        "no Resume is offered for a held result"
    );
    assert!(
        cx.debug_bounds("flow-run-blocked").is_none(),
        "a held result is not drawn as an ordinary blocked card"
    );

    // The result gate is held, not done: only summary counts in the rail.
    assert!(
        cx.update(|window, _| window.try_find_by_label("1 / 3 done").is_some()),
        "the rail counts only the finished summary, never the held result gate"
    );
    assert!(
        cx.update(|window, _| window.try_find_by_label("2 / 3 done").is_none()),
        "the held gate is not counted done"
    );

    open_run_menu(cx);
    assert!(
        cx.debug_bounds("flow-run-menu-resume").is_none(),
        "the overflow menu does not offer Resume for a held result"
    );
    assert!(
        cx.debug_bounds("flow-run-menu-approve-result").is_some(),
        "the overflow menu offers Approve result"
    );
    assert!(
        cx.debug_bounds("flow-run-abandon").is_some(),
        "Abandon stays eligible for a held result"
    );
    close_run_menu(cx);

    cleanup(home);
}

/// FL-15: while another run drives the repository, Start/Resume is disabled
/// with the active run named before any click; pressing it never reaches the
/// host.
#[gpui_kit::gpui::test]
fn another_run_driving_the_repo_disables_start_with_its_name(cx: &mut TestAppContext) {
    let _guard = hold_home();
    let home = scratch_home("repo-busy");
    cx.update(gpui_kit::init);
    cx.update(theme::apply_kit_theme);

    let (repo, issue) = seed_repo(&home, "repo-a", true);
    let other = repo.join(".scratch/other");
    fs::create_dir_all(other.join("issues")).expect("other issue folder");
    fs::write(
        other.join("spec.md"),
        "---\nstatus: ready-for-agent\n---\n\n# Other run\n\nBody.\n",
    )
    .expect("other spec.md");
    let other = other.canonicalize().expect("canonical other issue");
    fs::write(
        warp_flow_core::layout::pinned_workflow(&other),
        "schema = 3\nname = \"probe\"\nrevision = 1\n\n[[step]]\n\
         id = \"work\"\nkind = \"harness\"\nskill = \"code\"\n",
    )
    .expect("other workflow");

    let (handle, page) = open_app(cx, vec![repo], fake_host());
    let cx = VisualTestContext::from_window(handle.into(), cx).into_mut();
    settle(cx);

    open_run_screen(cx);
    click(cx, "flow-run-start");
    pump_until_phase(cx, &page, &issue, "demo to be driven", Phase::is_driving);
    click(cx, "flow-run-back");
    click(cx, "flow-card-repo-a-other");
    settle(cx);

    let reason = "Waiting for run `demo` to finish; one run per repository at a time.";
    assert!(
        cx.debug_bounds("flow-run-focus-ready").is_some(),
        "the second ready run opens on its Start focus"
    );
    assert!(
        cx.update(|window, _| window.try_find_by_label(reason).is_some()),
        "the busy reason names the active run before the click"
    );
    assert!(
        cx.debug_bounds("flow-run-start").is_some(),
        "the Start verb stays visible while busy, disabled rather than hidden"
    );

    click(cx, "flow-run-start");
    settle(cx);
    assert_eq!(
        phase_of(cx, &page, &other),
        None,
        "the disabled Start never reaches the host"
    );

    stop_host(cx, &page);
    cleanup(home);
}
