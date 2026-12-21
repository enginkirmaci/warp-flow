#![cfg(unix)]

//! Headless probes for Flow's run-dispatch autostart and passive CLI paths.
//!
//! A fake registry, fake `warp-agent` GUI and fake `warp-agent-cli` live in a
//! scratch home; the companion publishes the endpoint of an in-process
//! protocol-4 fake door. The probes prove that the real CLI subprocess and the
//! app host start the headless companion on run dispatch, never launch the
//! GUI, and keep `--dry-run` passive.

use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde_json::{Value, json};
use warp_flow::host::{Host, Phase};
use warp_flow_core::Document;
use warpui_kit_platform::registry::{self, AppsFile};

const TOKEN: &str = "flow-probe-token";
const SESSION: &str = "session-flow-autostart";
const HARNESS: &str = "dsh";
const MODEL: &str = "probe/model";

/// A temp directory that removes itself.
struct ScratchDir {
    path: PathBuf,
}

impl ScratchDir {
    fn new(name: &str) -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        let path = std::env::temp_dir().join(format!(
            "warp-flow-client-autostart-{name}-{}-{nanos}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir_all(&path).expect("probe directory");
        Self { path }
    }

    fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for ScratchDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

#[derive(Clone, Debug)]
struct Recorded {
    cmd: String,
    method: Option<String>,
}

/// In-process protocol-4 fake door. Keep-alive per connection; answers the
/// harness flow Flow uses (`metadata`, `models`, `start`, `subscribe`,
/// `create`, `send_prompt`, `transcript`, `interrupt`).
struct FakeDoor {
    port: u16,
    records: Arc<Mutex<Vec<Recorded>>>,
    stop: Arc<AtomicBool>,
    handle: Option<JoinHandle<()>>,
}

impl FakeDoor {
    fn start() -> Self {
        let listener = TcpListener::bind(("127.0.0.1", 0)).expect("bind fake door");
        let port = listener.local_addr().expect("fake door addr").port();
        listener
            .set_nonblocking(true)
            .expect("nonblocking fake door");
        let records = Arc::new(Mutex::new(Vec::new()));
        let stop = Arc::new(AtomicBool::new(false));
        let thread_records = Arc::clone(&records);
        let thread_stop = Arc::clone(&stop);
        let handle = thread::Builder::new()
            .name("flow-fake-door".to_owned())
            .spawn(move || {
                while !thread_stop.load(Ordering::SeqCst) {
                    match listener.accept() {
                        Ok((stream, _)) => {
                            if stream.set_nonblocking(false).is_ok() {
                                let records = Arc::clone(&thread_records);
                                thread::spawn(move || serve(stream, &records));
                            }
                        }
                        Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                            thread::sleep(Duration::from_millis(2));
                        }
                        Err(_) => return,
                    }
                }
            })
            .expect("start fake door thread");
        Self {
            port,
            records,
            stop,
            handle: Some(handle),
        }
    }

    fn port(&self) -> u16 {
        self.port
    }

    fn records(&self) -> Vec<Recorded> {
        lock(&self.records).clone()
    }
}

impl Drop for FakeDoor {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

fn serve(stream: TcpStream, records: &Arc<Mutex<Vec<Recorded>>>) {
    let Ok(read_half) = stream.try_clone() else {
        return;
    };
    let mut reader = BufReader::new(read_half);
    let mut writer = stream;
    let mut line = String::new();
    if reader.read_line(&mut line).unwrap_or(0) == 0 {
        return;
    }
    let authenticated = serde_json::from_str::<Value>(line.trim())
        .map(|frame| frame.get("auth").and_then(Value::as_str) == Some(TOKEN))
        .unwrap_or(false);
    if send(&mut writer, &json!({"ok": authenticated})).is_err() || !authenticated {
        return;
    }
    let mut subscription: Option<String> = None;
    loop {
        line.clear();
        match reader.read_line(&mut line) {
            Ok(0) => return,
            Ok(_) => {}
            Err(_) => return,
        }
        let Ok(frame) = serde_json::from_str::<Value>(line.trim()) else {
            return;
        };
        let id = frame.get("id").cloned().unwrap_or(Value::Null);
        let cmd = frame
            .get("cmd")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned();
        let method = frame
            .get("method")
            .and_then(Value::as_str)
            .map(str::to_owned);
        let params = frame.get("params").cloned().unwrap_or(Value::Null);
        lock(records).push(Recorded {
            cmd: cmd.clone(),
            method: method.clone(),
        });
        let result = match (cmd.as_str(), method.as_deref()) {
            ("ping", _) => send(
                &mut writer,
                &json!({"id": id, "ok": true, "version": 4, "app": "warp-agent"}),
            ),
            ("harness", Some("metadata")) => send(
                &mut writer,
                &json!({
                    "id": id,
                    "ok": true,
                    "harnesses": [{
                        "id": HARNESS,
                        "label": "DeepSeek (dsh)",
                        "connection": "managed",
                        "enabled": true,
                        "available": true,
                        "state": "ready",
                    }],
                }),
            ),
            ("models", _) => send(
                &mut writer,
                &json!({
                    "id": id,
                    "ok": true,
                    "models": [MODEL],
                    "catalog": [{
                        "key": MODEL,
                        "harness": HARNESS,
                        "variants": ["low", "high"],
                        "context_limit": 0,
                    }],
                }),
            ),
            ("harness", Some("start")) => send(&mut writer, &json!({"id": id, "ok": true})),
            ("subscribe", _) => {
                subscription = frame
                    .get("subscription")
                    .and_then(Value::as_str)
                    .map(str::to_owned);
                send(&mut writer, &json!({"id": id, "ok": true}))
            }
            ("unsubscribe", _) => {
                if subscription.as_deref() == frame.get("subscription").and_then(Value::as_str) {
                    subscription = None;
                }
                send(&mut writer, &json!({"id": id, "ok": true}))
            }
            ("harness", Some("create")) => {
                let title = params.get("title").cloned().unwrap_or(Value::Null);
                let push = push_event(
                    &mut writer,
                    "session-changed",
                    json!({"title": title, "parent": null, "agent": null}),
                    subscription.as_deref(),
                );
                if push.is_ok() {
                    send(
                        &mut writer,
                        &json!({
                            "id": id,
                            "ok": true,
                            "title": title,
                            "parent": null,
                            "directory": params.get("directory").cloned().unwrap_or(Value::Null),
                            "updated_ms": 1_795_271_546_014_u64,
                            "created_ms": 1_795_271_546_014_u64,
                        }),
                    )
                } else {
                    push
                }
            }
            ("harness", Some("send_prompt")) => send(&mut writer, &json!({"id": id, "ok": true}))
                .and_then(|()| {
                    push_event(
                        &mut writer,
                        "session-status",
                        json!({"state": "busy"}),
                        subscription.as_deref(),
                    )?;
                    push_event(
                        &mut writer,
                        "session-status",
                        json!({"state": "idle"}),
                        subscription.as_deref(),
                    )
                }),
            ("harness", Some("transcript")) => send(
                &mut writer,
                &json!({
                    "id": id,
                    "ok": true,
                    "messages": [
                        {
                            "message": {"id": "msg-user", "role": "user"},
                            "parts": [
                                {"id": "msg-user-0", "payload": {"kind": "text", "text": "prompt"}}
                            ],
                        },
                        {
                            "message": {"id": "dsh-1-1", "role": "assistant"},
                            "parts": [
                                {"id": "dsh-1-1-t0", "payload": {"kind": "text", "text": "ok"}}
                            ],
                        },
                    ],
                }),
            ),
            ("harness", Some("interrupt")) => send(&mut writer, &json!({"id": id, "ok": true})),
            _ => send(
                &mut writer,
                &json!({"id": id, "ok": false, "error": format!("unexpected command `{cmd}`")}),
            ),
        };
        if result.is_err() {
            return;
        }
    }
}

fn push_event(
    stream: &mut TcpStream,
    kind: &str,
    data: Value,
    subscription: Option<&str>,
) -> std::io::Result<()> {
    send(
        stream,
        &json!({
            "event": "harness-event",
            "harness": HARNESS,
            "type": kind,
            "session": SESSION,
            "data": data,
            "subscription": subscription.unwrap_or_default(),
        }),
    )
}

fn send(stream: &mut TcpStream, frame: &Value) -> std::io::Result<()> {
    let mut line = serde_json::to_string(frame).map_err(std::io::Error::other)?;
    line.push('\n');
    stream.write_all(line.as_bytes())?;
    stream.flush()
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

fn sh_quote(path: &Path) -> String {
    format!("'{}'", path.display().to_string().replace('\'', "'\\''"))
}

fn write_executable(path: &Path, content: &str) {
    use std::os::unix::fs::PermissionsExt as _;
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).expect("create parent");
    }
    fs::write(path, content).expect("write fake executable");
    let mut permissions = fs::metadata(path).expect("metadata").permissions();
    permissions.set_mode(0o755);
    fs::set_permissions(path, permissions).expect("chmod");
}

/// A scratch home with a fake registered GUI and a fake companion CLI.
struct FakeHome {
    home: PathBuf,
    agent_dir: PathBuf,
    gui_marker: PathBuf,
    spawn_marker: PathBuf,
}

impl FakeHome {
    fn new(scratch: &ScratchDir, door: &FakeDoor) -> Self {
        let home = scratch.path().join("home");
        let agent_dir = home.join(".warp").join("agent");
        let bin = home.join("bin");
        fs::create_dir_all(&bin).expect("bin directory");
        let gui_marker = bin.join("gui-launched");
        let spawn_marker = bin.join("cli-spawned");
        let gui = bin.join("warp-agent");
        write_executable(
            &gui,
            &format!(
                "#!/bin/sh\nprintf 'gui\\n' >> {}\nexit 0\n",
                sh_quote(&gui_marker)
            ),
        );
        let companion = bin.join("warp-agent-cli");
        write_executable(
            &companion,
            &format!(
                "#!/bin/sh\n\
                 [ \"$1\" = serve ] || {{ printf 'bad-args:%s\\n' \"$*\" >> {marker}; exit 9; }}\n\
                 printf 'spawned\\n' >> {marker}\n\
                 mkdir -p {agent_dir}\n\
                 printf '%s\\n' '{token}' > {token_file}\n\
                 printf '%s\\n' '{port}' > {port_file}\n\
                 exit 0\n",
                marker = sh_quote(&spawn_marker),
                agent_dir = sh_quote(&agent_dir),
                token = TOKEN,
                token_file = sh_quote(&agent_dir.join("ipc.token")),
                port_file = sh_quote(&agent_dir.join("ipc.port")),
                port = door.port(),
            ),
        );
        let registry_file = home.join(".warp").join("apps.json");
        fs::create_dir_all(registry_file.parent().expect("registry parent"))
            .expect("registry parent directory");
        let mut apps = AppsFile::default();
        apps.set("warp-agent", &gui);
        registry::write_at(&registry_file, &apps).expect("write fake registry");
        Self {
            home,
            agent_dir,
            gui_marker,
            spawn_marker,
        }
    }

    fn spawns(&self) -> usize {
        fs::read_to_string(&self.spawn_marker)
            .map(|text| text.lines().count())
            .unwrap_or(0)
    }

    fn assert_gui_never_launched(&self) {
        assert!(
            !self.gui_marker.exists(),
            "run dispatch must never launch the fake GUI"
        );
    }
}

const HARNESS_WORKFLOW: &str = r#"
schema = 3
name = "probe"
revision = 1

[[step]]
id = "analyze"
kind = "harness"
skill = "analyze"
"#;

/// One committed repository with an issue folder.
struct Fixture {
    _scratch: ScratchDir,
    issue: PathBuf,
}

impl Fixture {
    fn new(name: &str, workflow: &str) -> Self {
        let scratch = ScratchDir::new(name);
        let repo = scratch.path().join("repo");
        fs::create_dir(&repo).expect("repository directory");
        git(&repo, &["init", "--initial-branch=main", "--quiet"]);
        git(&repo, &["config", "user.email", "engine@example.com"]);
        git(&repo, &["config", "user.name", "Engine Probe"]);
        git(&repo, &["config", "commit.gpgsign", "false"]);
        fs::create_dir_all(warp_flow_core::layout::dir(&repo)).expect("the .flow folder");
        fs::write(repo.join("readme.md"), "probe\n").expect("readme");
        let issue = repo.join(".scratch/demo");
        fs::create_dir_all(issue.join("issues")).expect("issue folder");
        fs::write(warp_flow_core::layout::pinned_workflow(&issue), workflow)
            .expect("workflow.toml");
        fs::write(
            issue.join("spec.md"),
            "---\nstatus: ready-for-agent\n---\n\n# Probe run\n\nBody.\n",
        )
        .expect("spec.md");
        git(&repo, &["add", "-A"]);
        git(&repo, &["commit", "--quiet", "-m", "issue"]);
        let issue = issue.canonicalize().expect("canonical issue");
        Self {
            _scratch: scratch,
            issue,
        }
    }
}

fn git(dir: &Path, args: &[&str]) {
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

/// The app host driver and the CLI are run paths: they must never send a
/// durable prompt. The explicit read-only Explain action is the one app-level
/// exception and lives outside these paths (covered by `explain_probe`).
fn assert_no_forbidden_commands(fake: &FakeDoor) {
    let records = fake.records();
    assert!(
        records.iter().any(|record| {
            record.cmd == "harness" && record.method.as_deref() == Some("create")
        }),
        "Flow creates its own harness session: {records:?}"
    );
    assert!(
        records.iter().any(|record| {
            record.cmd == "harness" && record.method.as_deref() == Some("send_prompt")
        }),
        "Flow sends the prompt to its own session: {records:?}"
    );
    for forbidden in [
        "run-prompt",
        "open-workspace",
        "new-chat",
        "cancel",
        "run",
        "runs",
    ] {
        assert!(
            !records.iter().any(|record| {
                record.cmd == forbidden || record.method.as_deref() == Some(forbidden)
            }),
            "Flow's run path must never send `{forbidden}`: {records:?}"
        );
    }
}

#[test]
fn warp_flow_cli_dry_run_is_headless_and_passive() {
    let _home_lock = HOME_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let fixture = Fixture::new("cli-dry-run", HARNESS_WORKFLOW);
    let fake = FakeDoor::start();
    let home = FakeHome::new(&fixture._scratch, &fake);

    let output = Command::new(env!("CARGO_BIN_EXE_warp-flow-cli"))
        .args([
            "run",
            fixture.issue.to_str().expect("issue path"),
            "--dry-run",
        ])
        .env("HOME", &home.home)
        .env("GIT_TERMINAL_PROMPT", "0")
        .output()
        .expect("warp-flow-cli runs");
    assert!(
        output.status.success(),
        "dry run exits 0: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("dry run: nothing was run"), "{stdout}");
    assert!(stdout.contains("analyze:"), "{stdout}");
    assert_eq!(home.spawns(), 0, "a dry run never starts the companion CLI");
    home.assert_gui_never_launched();
    assert!(
        !home.agent_dir.join("ipc.port").exists(),
        "a dry run publishes no endpoint"
    );
    assert!(
        !fixture.issue.join("run.md").exists(),
        "a dry run writes no run record"
    );
    assert!(fake.records().is_empty(), "a dry run connects to no door");
}

#[test]
fn warp_flow_cli_real_run_starts_the_fake_cli_once_and_never_the_gui() {
    let _home_lock = HOME_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let fixture = Fixture::new("cli-real-run", HARNESS_WORKFLOW);
    let fake = FakeDoor::start();
    let home = FakeHome::new(&fixture._scratch, &fake);

    let output = Command::new(env!("CARGO_BIN_EXE_warp-flow-cli"))
        .args(["run", fixture.issue.to_str().expect("issue path")])
        .env("HOME", &home.home)
        .env("GIT_TERMINAL_PROMPT", "0")
        .output()
        .expect("warp-flow-cli runs");
    assert!(
        output.status.success(),
        "real run exits 0: stdout={} stderr={}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("done"), "{stdout}");
    let record = Document::read(fixture.issue.join("run.md")).expect("run.md parses");
    assert_eq!(record.front.get("status"), Some("done"));
    assert_eq!(
        home.spawns(),
        1,
        "the headless companion starts once on demand"
    );
    home.assert_gui_never_launched();
    assert_no_forbidden_commands(&fake);
}

/// Point `HOME` at `home` for the lifetime of the guard.
struct HomeGuard {
    previous: Option<std::ffi::OsString>,
}

impl HomeGuard {
    fn set(home: &Path) -> Self {
        let previous = std::env::var_os("HOME");
        // SAFETY: every test in this file holds HOME_LOCK for its whole
        // scenario, including fixture setup and child spawns, so no other
        // test thread is reading the process environment or spawning a child
        // while HOME changes.
        unsafe { std::env::set_var("HOME", home) };
        Self { previous }
    }
}

impl Drop for HomeGuard {
    fn drop(&mut self) {
        // SAFETY: see `HomeGuard::set`.
        match &self.previous {
            Some(previous) => unsafe { std::env::set_var("HOME", previous) },
            None => unsafe { std::env::remove_var("HOME") },
        }
    }
}

/// `HOME` is process-global; the host probe mutates it, so every test in this
/// file serializes its whole scenario on this lock.
static HOME_LOCK: Mutex<()> = Mutex::new(());

#[test]
fn the_app_host_starts_the_fake_cli_once_and_completes_without_the_gui() {
    let _home_lock = HOME_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let fixture = Fixture::new("host-real-run", HARNESS_WORKFLOW);
    let fake = FakeDoor::start();
    let home = FakeHome::new(&fixture._scratch, &fake);
    let _guard = HomeGuard::set(&home.home);

    let host = Host::new();
    host.start(&fixture.issue).expect("start the run");
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        match host.phase(&fixture.issue) {
            Some(Phase::Done) => break,
            Some(Phase::Failed | Phase::Blocked | Phase::Abandoned) => {
                let snapshot = host.snapshot();
                let run = snapshot.run(&fixture.issue);
                panic!("the host run did not finish: {run:?}");
            }
            _ => {}
        }
        let snapshot = host.snapshot();
        assert!(
            Instant::now() < deadline,
            "the host run did not finish in time: {:?}",
            snapshot.run(&fixture.issue)
        );
        thread::sleep(Duration::from_millis(10));
    }
    let record = Document::read(fixture.issue.join("run.md")).expect("run.md parses");
    assert_eq!(record.front.get("status"), Some("done"));
    assert_eq!(
        home.spawns(),
        1,
        "the app host starts the headless companion once"
    );
    home.assert_gui_never_launched();
    assert_no_forbidden_commands(&fake);
    host.shutdown_within(Duration::from_secs(1));
}
