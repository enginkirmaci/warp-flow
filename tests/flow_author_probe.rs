//! Headless probes for the app authoring host (Task 09).
//!
//! What is proved with a fake headless companion and an in-process protocol-4
//! fake door: only an explicit `AuthorHost::start` starts the companion (a
//! passive catalog read and snapshot/cancel lookups never do), the session runs
//! in an isolated temporary checkout outside the target repository, the target
//! working tree and `.flow/` have the same fingerprint before and after a
//! successful draft, an error, a timeout, a cancel and a quit, and the
//! temporary checkout is removed on every one of those paths.
//!
//! What is proved with the injectable runner seam: a non-git folder and a
//! subfolder of a repository are refused before any session, the checkout is
//! seeded from tracked current files plus the current `.flow/` (never the
//! target's `.git`), one draft per repository is enforced, a late result after
//! cancel is discarded, a target change during drafting is detected, cleanup
//! warnings are surfaced, and the app quit guard cancels and cleans up every
//! worker. A fake composer drives the public `Authoring` trait with a fake
//! host, so the UI task needs no door, companion or model to test its states.
//!
//! There is no live Warp Agent and no real model: the only spawned child is
//! the fake `warp-agent-cli` script, the fake GUI writes nothing and is
//! asserted never launched, and the fake door listens on `127.0.0.1:0`.

#![cfg(unix)]

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde_json::{Value, json};
use warp_flow::app::window_guard_with_author;
use warp_flow::author_host::{
    AuthorHost, AuthorPhase, AuthorRequest, AuthorSnapshot, AuthorStartError, Authoring,
};
use warp_flow::host::Host;
use warp_flow_core::author::{Draft, DraftError, ExampleFlow};
use warp_flow_core::door::DoorTimeouts;
use warp_flow_core::graph::Workflow;

const TOKEN: &str = "flow-author-probe-token";
const HARNESS: &str = "dsh";
const MODEL: &str = "probe/model";
const SESSION: &str = "flow-author-session-0001";

/// `HOME` is process-global; every scenario holds this lock, including scratch
/// git fixtures and child spawns, so no test observes another's fake home.
static HOME_LOCK: Mutex<()> = Mutex::new(());

fn hold_home() -> MutexGuard<'static, ()> {
    HOME_LOCK
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// A unique directory under the system temp directory, removed on drop.
struct ScratchDir {
    path: PathBuf,
}

impl ScratchDir {
    fn new(name: &str) -> Self {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        let path = std::env::temp_dir().join(format!(
            "warp-flow-author-probe-{name}-{}-{nanos}-{}",
            std::process::id(),
            NEXT_ID.fetch_add(1, Ordering::Relaxed)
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

static NEXT_ID: AtomicU64 = AtomicU64::new(0);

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

/// One valid schema-3 workflow with a shipped skill and no catalog names.
fn flow_toml(name: &str, revision: u32) -> String {
    format!(
        r#"schema = 3
name = "{name}"
revision = {revision}

[[step]]
id = "code"
kind = "harness"
skill = "code"
"#
    )
}

/// One committed repository with tracked files and a tracked legacy flow; a
/// current named flow is added untracked after the commit so both the seeded
/// `.flow/` and the flow context include it.
struct Fixture {
    _scratch: ScratchDir,
    repo: PathBuf,
}

impl Fixture {
    fn new(name: &str) -> Self {
        let scratch = ScratchDir::new(name);
        let repo = scratch.path().join("repo");
        fs::create_dir(&repo).expect("repository directory");
        git(&repo, &["init", "--initial-branch=main", "--quiet"]);
        git(&repo, &["config", "user.email", "engine@example.com"]);
        git(&repo, &["config", "user.name", "Engine Probe"]);
        git(&repo, &["config", "commit.gpgsign", "false"]);
        fs::create_dir_all(repo.join("src")).expect("source folder");
        fs::create_dir_all(warp_flow_core::layout::dir(&repo)).expect("the .flow folder");
        fs::write(repo.join("README.md"), "probe readme\n").expect("readme");
        fs::write(repo.join("src/lib.rs"), "pub fn probe() {}\n").expect("source file");
        fs::write(
            warp_flow_core::layout::workflow_file(&repo),
            flow_toml("existing", 2),
        )
        .expect("tracked legacy flow");
        git(&repo, &["add", "-A"]);
        git(&repo, &["commit", "--quiet", "-m", "fixture"]);
        // A current named flow, untracked: discovery and seeding must include
        // it even though git does not list it.
        fs::write(repo.join(".flow/extra.toml"), flow_toml("extra", 1))
            .expect("untracked named flow");
        let repo = repo.canonicalize().expect("canonical repository");
        Self {
            _scratch: scratch,
            repo,
        }
    }
}

/// An independent fingerprint of the whole target tree, including `.git`, so
/// the probe is stricter than the host's working-tree hash. It is not the
/// host's `target_fingerprint`.
fn tree_fingerprint(root: &Path) -> String {
    struct Digest(u64);

    impl Digest {
        fn new() -> Self {
            Self(0xcbf2_9ce4_8422_2325)
        }

        fn bytes(&mut self, bytes: &[u8]) {
            for &byte in bytes {
                self.0 ^= u64::from(byte);
                self.0 = self.0.wrapping_mul(0x0000_0100_0000_01b3);
            }
        }

        fn u64(&mut self, value: u64) {
            self.bytes(&value.to_le_bytes());
        }

        fn path(&mut self, path: &Path) {
            use std::os::unix::ffi::OsStrExt as _;
            let bytes = path.as_os_str().as_bytes();
            self.u64(bytes.len() as u64);
            self.bytes(bytes);
        }
    }

    fn walk(directory: &Path, relative: &Path, digest: &mut Digest) {
        let mut entries: Vec<_> = fs::read_dir(directory)
            .expect("read a fixture directory")
            .collect::<Result<Vec<_>, _>>()
            .expect("fixture entries");
        entries.sort_by_key(|entry| entry.file_name());
        for entry in entries {
            let name = entry.file_name();
            let path = entry.path();
            let relative = if relative.as_os_str().is_empty() {
                PathBuf::from(&name)
            } else {
                relative.join(&name)
            };
            let metadata = fs::symlink_metadata(&path).expect("fixture metadata");
            if metadata.file_type().is_symlink() {
                digest.bytes(b"l");
                digest.path(&relative);
                digest.path(&fs::read_link(&path).expect("fixture symlink"));
            } else if metadata.is_dir() {
                digest.bytes(b"d");
                digest.path(&relative);
                walk(&path, &relative, digest);
            } else if metadata.is_file() {
                digest.bytes(b"f");
                digest.path(&relative);
                digest.u64(metadata.len());
                digest.bytes(&fs::read(&path).expect("fixture file"));
            } else {
                digest.bytes(b"o");
                digest.path(&relative);
            }
        }
    }

    let root = root.canonicalize().expect("canonical fixture root");
    let mut digest = Digest::new();
    walk(&root, Path::new(""), &mut digest);
    format!("{:016x}", digest.0)
}

fn wait_until(what: &str, timeout: Duration, mut check: impl FnMut() -> bool) {
    let deadline = Instant::now() + timeout;
    loop {
        if check() {
            return;
        }
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        thread::sleep(Duration::from_millis(10));
    }
}

fn wait_for_snapshot<F>(host: &AuthorHost, repo: &Path, what: &str, predicate: F) -> AuthorSnapshot
where
    F: Fn(&AuthorSnapshot) -> bool,
{
    let deadline = Instant::now() + Duration::from_secs(15);
    let mut last = None;
    loop {
        if let Some(snapshot) = host.snapshot(repo) {
            if predicate(&snapshot) {
                return snapshot;
            }
            last = Some(snapshot);
        }
        assert!(
            Instant::now() < deadline,
            "timed out waiting for {what}; last snapshot: {last:?}"
        );
        thread::sleep(Duration::from_millis(10));
    }
}

fn wait_failed(host: &AuthorHost, repo: &Path) -> AuthorSnapshot {
    wait_for_snapshot(host, repo, "a failed draft", |snapshot| {
        snapshot.phase == AuthorPhase::Failed
    })
}

fn wait_cancelled(host: &AuthorHost, repo: &Path) -> AuthorSnapshot {
    wait_for_snapshot(host, repo, "a cancelled draft", |snapshot| {
        snapshot.phase == AuthorPhase::Cancelled
    })
}

fn wait_done(host: &AuthorHost, repo: &Path) -> AuthorSnapshot {
    wait_for_snapshot(host, repo, "a done draft", |snapshot| {
        snapshot.phase == AuthorPhase::Done
    })
}

fn draft_for(name: &str) -> Draft {
    let toml = flow_toml(name, 9);
    let workflow = Workflow::parse(&toml).expect("the probe draft parses");
    Draft {
        workflow,
        toml,
        session: "probe-session".to_owned(),
        based_on: None,
        cleanup_warnings: Vec::new(),
    }
}

// ---------------------------------------------------------------------------
// Fake protocol-4 door, fake companion CLI and fake GUI.
// ---------------------------------------------------------------------------

/// How the fake door ends one prompt turn.
#[derive(Clone)]
enum DoorMode {
    /// Write `content` to `<session directory>/.flow/workflow.toml`, then idle.
    Artifact(String),
    /// Acknowledge the prompt and complete the turn with idle without writing.
    WriteNothing,
    /// Acknowledge the prompt and push nothing: only timeout or cancel ends it.
    Silent,
}

/// One request the fake received, in order (the handshake ping is not kept).
#[derive(Debug, Clone)]
struct Recorded {
    cmd: String,
    method: Option<String>,
    frame: Value,
}

impl Recorded {
    fn label(&self) -> String {
        match &self.method {
            Some(method) => format!("{}:{method}", self.cmd),
            None => self.cmd.clone(),
        }
    }

    fn params(&self) -> &Value {
        static NULL: Value = Value::Null;
        self.frame.get("params").unwrap_or(&NULL)
    }

    fn directory(&self) -> Option<&str> {
        self.params().get("directory").and_then(Value::as_str)
    }
}

/// In-process NDJSON protocol-4 door on a kernel-assigned loopback port.
struct FakeDoor {
    port: u16,
    records: Arc<Mutex<Vec<Recorded>>>,
    prompts: Arc<AtomicUsize>,
    stop: Arc<AtomicBool>,
    handle: Option<JoinHandle<()>>,
}

impl FakeDoor {
    fn start(mode: DoorMode) -> Self {
        let listener = TcpListener::bind(("127.0.0.1", 0)).expect("bind the fake door");
        let port = listener
            .local_addr()
            .expect("the fake door has an address")
            .port();
        listener.set_nonblocking(true).expect("a pollable listener");
        let records = Arc::new(Mutex::new(Vec::new()));
        let prompts = Arc::new(AtomicUsize::new(0));
        let stop = Arc::new(AtomicBool::new(false));
        let thread_records = Arc::clone(&records);
        let thread_prompts = Arc::clone(&prompts);
        let thread_stop = Arc::clone(&stop);
        let handle = thread::Builder::new()
            .name("fake-author-app-door".to_owned())
            .spawn(move || {
                while !thread_stop.load(Ordering::SeqCst) {
                    match listener.accept() {
                        Ok((stream, _)) => {
                            if stream.set_nonblocking(false).is_ok() {
                                let records = Arc::clone(&thread_records);
                                let prompts = Arc::clone(&thread_prompts);
                                let mode = mode.clone();
                                let _ = thread::Builder::new()
                                    .name("fake-author-app-connection".to_owned())
                                    .spawn(move || serve(stream, &records, &prompts, mode));
                            }
                        }
                        Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                            thread::sleep(Duration::from_millis(2));
                        }
                        Err(_) => return,
                    }
                }
            })
            .expect("start the fake door thread");
        Self {
            port,
            records,
            prompts,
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

    fn prompt_count(&self) -> usize {
        self.prompts.load(Ordering::SeqCst)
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

fn serve(
    stream: TcpStream,
    records: &Arc<Mutex<Vec<Recorded>>>,
    prompts: &Arc<AtomicUsize>,
    mode: DoorMode,
) {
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
        if cmd == "ping" {
            let _ = send(
                &mut writer,
                &json!({"id": id, "ok": true, "version": 4, "app": "warp-agent"}),
            );
            continue;
        }
        lock(records).push(Recorded {
            cmd: cmd.clone(),
            method: method.clone(),
            frame: frame.clone(),
        });
        let result = match (cmd.as_str(), method.as_deref()) {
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
                send(
                    &mut writer,
                    &json!({
                        "id": id,
                        "ok": true,
                        "subscription": frame.get("subscription").cloned().unwrap_or(Value::Null),
                    }),
                )
            }
            ("unsubscribe", _) => {
                let requested = frame.get("subscription").and_then(Value::as_str);
                if subscription.as_deref() == requested {
                    subscription = None;
                }
                send(
                    &mut writer,
                    &json!({
                        "id": id,
                        "ok": true,
                        "subscription": frame.get("subscription").cloned().unwrap_or(Value::Null),
                        "unsubscribed": true,
                    }),
                )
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
                            "directory": params.get("directory").cloned().unwrap_or(Value::Null),
                        }),
                    )
                } else {
                    push
                }
            }
            ("harness", Some("send_prompt")) => {
                prompts.fetch_add(1, Ordering::SeqCst);
                send(&mut writer, &json!({"id": id, "ok": true})).and_then(|()| {
                    if let DoorMode::Artifact(content) = &mode
                        && let Some(directory) = params.get("directory").and_then(Value::as_str)
                    {
                        let path = Path::new(directory).join(".flow").join("workflow.toml");
                        if let Some(parent) = path.parent() {
                            let _ = fs::create_dir_all(parent);
                        }
                        let _ = fs::write(&path, content);
                    }
                    let sub = subscription.clone().unwrap_or_default();
                    push_event(
                        &mut writer,
                        "session-status",
                        json!({"state": "busy"}),
                        Some(sub.as_str()),
                    )?;
                    if !matches!(mode, DoorMode::Silent) {
                        push_event(
                            &mut writer,
                            "session-status",
                            json!({"state": "idle"}),
                            Some(sub.as_str()),
                        )?;
                    }
                    Ok(())
                })
            }
            ("harness", Some("interrupt")) => send(&mut writer, &json!({"id": id, "ok": true})),
            _ => send(
                &mut writer,
                &json!({
                    "id": id,
                    "ok": false,
                    "error": format!("the probe does not handle `{cmd}`"),
                }),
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
        let mut apps = warpui_kit_platform::registry::AppsFile::default();
        apps.set("warp-agent", &gui);
        warpui_kit_platform::registry::write_at(&registry_file, &apps)
            .expect("write fake registry");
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
            "authoring must never launch the fake GUI"
        );
    }
}

/// Point `HOME` at `home` for the lifetime of the guard.
struct HomeGuard {
    previous: Option<OsString>,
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

fn labels(records: &[Recorded]) -> Vec<String> {
    records.iter().map(Recorded::label).collect()
}

fn assert_no_forbidden_commands(fake: &FakeDoor) {
    let records = fake.records();
    assert!(
        records
            .iter()
            .any(|record| record.label() == "harness:create"),
        "authoring creates its own harness session: {records:?}"
    );
    assert!(
        records
            .iter()
            .any(|record| record.label() == "harness:send_prompt"),
        "authoring sends its own prompt: {records:?}"
    );
    for forbidden in [
        "run-prompt",
        "open-workspace",
        "new-chat",
        "cancel",
        "run",
        "runs",
        "adopt",
        "recover",
    ] {
        assert!(
            !records.iter().any(|record| {
                record.cmd == forbidden || record.method.as_deref() == Some(forbidden)
            }),
            "authoring must never send `{forbidden}`: {records:?}"
        );
    }
}

/// The fake companion's endpoint files stay until the scratch home is dropped.
fn host_request(repo: &Path, description: &str) -> AuthorRequest {
    AuthorRequest::new(repo.to_path_buf(), description)
}

fn long_timeouts() -> DoorTimeouts {
    DoorTimeouts {
        session: Duration::from_secs(5),
        idle: Duration::from_secs(30),
        turn: Duration::from_secs(60),
    }
}

// ---------------------------------------------------------------------------
// Real host, fake companion and fake door.
// ---------------------------------------------------------------------------

#[test]
fn passive_reads_never_start_the_companion_and_explicit_generate_starts_it_once() {
    let _home = hold_home();
    let fixture = Fixture::new("passive-and-explicit");
    let fake = FakeDoor::start(DoorMode::Artifact(flow_toml("draft-flow", 7)));
    let home = FakeHome::new(&fixture._scratch, &fake);
    let _guard = HomeGuard::set(&home.home);
    let before = tree_fingerprint(&fixture.repo);

    // Passive catalog read, host construction and snapshot/cancel lookups:
    // none of these may spawn the companion or connect to the door.
    assert!(
        warp_flow_core::door::read_catalog().is_err(),
        "no endpoint exists before an explicit start"
    );
    let host = AuthorHost::new();
    assert!(host.snapshot(&fixture.repo).is_none());
    assert!(host.snapshots().is_empty());
    assert!(host.cancel(&fixture.repo).is_err());
    host.shutdown_within(Duration::from_millis(100));
    assert_eq!(
        home.spawns(),
        0,
        "passive reads and lookups never start the companion"
    );
    assert!(
        !home.agent_dir.join("ipc.port").exists(),
        "passive paths publish no endpoint"
    );
    home.assert_gui_never_launched();
    assert!(
        fake.records().is_empty(),
        "passive paths connect to no door: {:?}",
        fake.records()
    );

    let example = ExampleFlow::new(
        "warp-flow",
        "implement",
        "schema = 3\nname = \"implement-example\"\nrevision = 1\n",
    );
    let request = host_request(
        &fixture.repo,
        "Add a review passage and a test gate before merge.",
    )
    .with_example(example);
    host.start(request)
        .expect("explicit Generate starts the worker");
    let snapshot = wait_done(&host, &fixture.repo);
    assert!(snapshot.error.is_none(), "{snapshot:?}");
    assert!(!snapshot.is_active());
    let draft = snapshot.draft.as_ref().expect("validated draft");
    assert_eq!(draft.workflow.name, "draft-flow");
    assert_eq!(
        draft.workflow.revision, 1,
        "the model's revision is normalized to 1"
    );
    assert_eq!(
        draft.based_on.as_deref(),
        Some("warp-flow / implement"),
        "the example label is transient result metadata"
    );
    assert!(
        snapshot.cleanup_warnings.is_empty(),
        "clean finish: {:?}",
        snapshot.cleanup_warnings
    );

    let workspace = snapshot.workspace.clone().expect("workspace path");
    assert!(
        !workspace.starts_with(&fixture.repo) && workspace != fixture.repo,
        "the session workspace is outside the target"
    );
    assert!(
        !workspace.exists(),
        "the temporary draft workspace is removed after success"
    );
    assert_eq!(
        tree_fingerprint(&fixture.repo),
        before,
        "the target working tree and .flow are byte-identical after drafting"
    );

    assert_eq!(
        home.spawns(),
        1,
        "explicit Generate ensures the headless companion once"
    );
    home.assert_gui_never_launched();
    assert_no_forbidden_commands(&fake);
    let records = fake.records();
    let record_labels = labels(&records);
    let position = |label: &str| {
        record_labels
            .iter()
            .position(|found| found == label)
            .unwrap_or_else(|| panic!("missing {label} in {record_labels:?}"))
    };
    assert!(
        position("harness:start") < position("harness:create"),
        "harness start precedes create: {record_labels:?}"
    );
    assert!(
        position("harness:create") < position("harness:send_prompt"),
        "create precedes the prompt: {record_labels:?}"
    );
    assert!(
        record_labels.iter().any(|label| label == "subscribe"),
        "authoring subscribes before create: {record_labels:?}"
    );

    let workspace_text = workspace.to_string_lossy().into_owned();
    for record in &records {
        if matches!(
            record.label().as_str(),
            "harness:start" | "harness:create" | "harness:send_prompt"
        ) {
            assert_eq!(
                record.directory(),
                Some(workspace_text.as_str()),
                "{} must use the isolated workspace, never the target",
                record.label()
            );
            assert_ne!(
                record.directory(),
                fixture.repo.to_str(),
                "the target must never be the session directory"
            );
        }
    }
    let prompt = records
        .iter()
        .find(|record| record.label() == "harness:send_prompt")
        .and_then(|record| record.params().get("text"))
        .and_then(Value::as_str)
        .expect("the prompt is sent");
    assert!(
        prompt.contains("Add a review passage and a test gate before merge."),
        "the prompt carries the description"
    );
    assert!(
        prompt.contains("warp-flow / implement"),
        "the prompt carries the selected example's label"
    );
    assert!(
        prompt.contains(&fixture.repo.display().to_string()),
        "the prompt names the target as read-only context"
    );
    assert!(
        prompt.contains(&workspace_text),
        "the prompt names the isolated workspace"
    );
    assert!(
        prompt.contains("existing") && prompt.contains("extra"),
        "the prompt names the target's existing flows"
    );
    host.shutdown_within(Duration::from_secs(1));
}

#[test]
fn a_draft_that_writes_nothing_fails_cleanly_and_never_writes_the_target() {
    let _home = hold_home();
    let fixture = Fixture::new("missing-artifact");
    let fake = FakeDoor::start(DoorMode::WriteNothing);
    let home = FakeHome::new(&fixture._scratch, &fake);
    let _guard = HomeGuard::set(&home.home);
    let before = tree_fingerprint(&fixture.repo);

    let host = AuthorHost::new();
    host.start(host_request(&fixture.repo, "Draft a flow."))
        .expect("the worker starts");
    let snapshot = wait_failed(&host, &fixture.repo);
    assert!(snapshot.draft.is_none(), "no draft is offered");
    let error = snapshot.error.as_deref().unwrap_or("");
    assert!(
        error.contains("did not write the draft") || error.contains("does not exist"),
        "the missing artifact is named: {error}"
    );
    let workspace = snapshot.workspace.clone().expect("workspace path");
    assert!(
        !workspace.exists(),
        "the workspace is removed after an error"
    );
    assert_eq!(
        tree_fingerprint(&fixture.repo),
        before,
        "the target is untouched after an error"
    );
    assert_eq!(home.spawns(), 1);
    home.assert_gui_never_launched();
    assert_no_forbidden_commands(&fake);
    host.shutdown_within(Duration::from_secs(1));
}

#[test]
fn an_invalid_artifact_fails_cleanly_and_never_writes_the_target() {
    let _home = hold_home();
    let fixture = Fixture::new("invalid-artifact");
    let fake = FakeDoor::start(DoorMode::Artifact("this is not a workflow".to_owned()));
    let home = FakeHome::new(&fixture._scratch, &fake);
    let _guard = HomeGuard::set(&home.home);
    let before = tree_fingerprint(&fixture.repo);

    let host = AuthorHost::new();
    host.start(host_request(&fixture.repo, "Draft a flow."))
        .expect("the worker starts");
    let snapshot = wait_failed(&host, &fixture.repo);
    assert!(snapshot.draft.is_none());
    let error = snapshot.error.as_deref().unwrap_or("");
    assert!(
        error.contains("not a valid workflow"),
        "the invalid artifact is named: {error}"
    );
    let workspace = snapshot.workspace.clone().expect("workspace path");
    assert!(
        !workspace.exists(),
        "the workspace is removed after an error"
    );
    assert_eq!(tree_fingerprint(&fixture.repo), before);
    assert_eq!(home.spawns(), 1);
    home.assert_gui_never_launched();
    assert_no_forbidden_commands(&fake);
    host.shutdown_within(Duration::from_secs(1));
}

#[test]
fn a_cancelled_draft_interrupts_cleans_up_and_never_appears_as_done() {
    let _home = hold_home();
    let fixture = Fixture::new("cancel");
    let fake = FakeDoor::start(DoorMode::Silent);
    let home = FakeHome::new(&fixture._scratch, &fake);
    let _guard = HomeGuard::set(&home.home);
    let before = tree_fingerprint(&fixture.repo);

    let host = AuthorHost::new();
    host.start(host_request(&fixture.repo, "Draft a flow slowly.").with_timeouts(long_timeouts()))
        .expect("the worker starts");
    let active = wait_for_snapshot(&host, &fixture.repo, "the prompt", |snapshot| {
        snapshot.phase == AuthorPhase::Generating && fake.prompt_count() >= 1
    });
    let workspace = active.workspace.clone().expect("workspace path");
    assert!(workspace.exists(), "the workspace exists while generating");

    host.cancel(&fixture.repo).expect("cancel is accepted");
    let snapshot = wait_cancelled(&host, &fixture.repo);
    assert!(
        snapshot.draft.is_none(),
        "a cancelled draft never offers a result: {:?}",
        snapshot.draft
    );
    assert!(
        snapshot
            .error
            .as_deref()
            .unwrap_or("")
            .contains("cancelled"),
        "{:?}",
        snapshot.error
    );
    assert!(!workspace.exists(), "the workspace is removed after cancel");
    assert_eq!(
        tree_fingerprint(&fixture.repo),
        before,
        "the target is untouched after cancel"
    );
    let records = fake.records();
    assert!(
        records
            .iter()
            .any(|record| record.label() == "harness:interrupt"),
        "cancel interrupts the active session: {:?}",
        labels(&records)
    );
    assert_eq!(home.spawns(), 1);
    home.assert_gui_never_launched();
    assert_no_forbidden_commands(&fake);
    assert!(
        host.cancel(&fixture.repo).is_err(),
        "cancelling a finished draft is refused"
    );
    host.shutdown_within(Duration::from_secs(1));
}

#[test]
fn a_stalled_draft_times_out_cleanly_and_interrupts_the_session() {
    let _home = hold_home();
    let fixture = Fixture::new("timeout");
    let fake = FakeDoor::start(DoorMode::Silent);
    let home = FakeHome::new(&fixture._scratch, &fake);
    let _guard = HomeGuard::set(&home.home);
    let before = tree_fingerprint(&fixture.repo);
    let timeouts = DoorTimeouts {
        session: Duration::from_secs(2),
        idle: Duration::from_millis(200),
        turn: Duration::from_secs(5),
    };

    let host = AuthorHost::new();
    host.start(host_request(&fixture.repo, "Draft a flow silently.").with_timeouts(timeouts))
        .expect("the worker starts");
    let snapshot = wait_failed(&host, &fixture.repo);
    assert!(snapshot.draft.is_none());
    let error = snapshot.error.as_deref().unwrap_or("");
    assert!(error.contains("timed out"), "the timeout is named: {error}");
    let workspace = snapshot.workspace.clone().expect("workspace path");
    assert!(
        !workspace.exists(),
        "the workspace is removed after timeout"
    );
    assert_eq!(
        tree_fingerprint(&fixture.repo),
        before,
        "the target is untouched after timeout"
    );
    let records = fake.records();
    assert!(
        records
            .iter()
            .any(|record| record.label() == "harness:interrupt"),
        "timeout interrupts the active session: {:?}",
        labels(&records)
    );
    assert_eq!(home.spawns(), 1);
    home.assert_gui_never_launched();
    assert_no_forbidden_commands(&fake);
    host.shutdown_within(Duration::from_secs(1));
}

#[test]
fn one_active_draft_per_repository_is_busy_until_cancelled() {
    let _home = hold_home();
    let fixture = Fixture::new("busy");
    let fake = FakeDoor::start(DoorMode::Silent);
    let home = FakeHome::new(&fixture._scratch, &fake);
    let _guard = HomeGuard::set(&home.home);
    let before = tree_fingerprint(&fixture.repo);

    let host = AuthorHost::new();
    host.start(host_request(&fixture.repo, "First draft.").with_timeouts(long_timeouts()))
        .expect("the first start is accepted");
    let first = wait_for_snapshot(&host, &fixture.repo, "the first prompt", |snapshot| {
        snapshot.phase == AuthorPhase::Generating && fake.prompt_count() >= 1
    });
    let first_workspace = first.workspace.clone().expect("first workspace");

    let second = host
        .start(host_request(&fixture.repo, "Second draft."))
        .expect_err("a second draft for the same repository is refused");
    match &second {
        AuthorStartError::Busy { repo, phase } => {
            assert_eq!(repo, &fixture.repo);
            assert!(phase.is_active(), "{phase}");
        }
        other => panic!("expected Busy, got {other:?}"),
    }
    assert!(
        second.to_string().contains("already has a draft"),
        "{second}"
    );
    assert_eq!(
        fake.prompt_count(),
        1,
        "the refused start sends no session prompt"
    );

    host.cancel(&fixture.repo).expect("cancel is accepted");
    wait_cancelled(&host, &fixture.repo);
    assert!(!first_workspace.exists());

    host.start(host_request(&fixture.repo, "Third draft.").with_timeouts(long_timeouts()))
        .expect("a new draft starts after the first was cancelled");
    let third = wait_for_snapshot(&host, &fixture.repo, "the second prompt", |snapshot| {
        snapshot.phase == AuthorPhase::Generating && fake.prompt_count() >= 2
    });
    let third_workspace = third.workspace.clone().expect("second workspace");
    assert_ne!(
        third_workspace, first_workspace,
        "each draft gets a distinct workspace"
    );
    host.cancel(&fixture.repo)
        .expect("second cancel is accepted");
    wait_cancelled(&host, &fixture.repo);
    assert!(!third_workspace.exists());
    assert_eq!(tree_fingerprint(&fixture.repo), before);
    assert_eq!(home.spawns(), 1, "the running fake companion is reused");
    home.assert_gui_never_launched();
    assert_no_forbidden_commands(&fake);
    host.shutdown_within(Duration::from_secs(1));
}

// ---------------------------------------------------------------------------
// Injectable runner seam: refusals, seeding, late results, target changes,
// cleanup warnings and quit.
// ---------------------------------------------------------------------------

#[test]
fn non_git_and_subdirectory_targets_are_refused_without_running_a_session() {
    let _home = hold_home();
    let scratch = ScratchDir::new("refusals");
    let plain = scratch.path().join("plain");
    fs::create_dir_all(&plain).expect("plain folder");
    fs::write(plain.join("file.txt"), "plain\n").expect("plain file");
    let before_plain = tree_fingerprint(&plain);

    let ran = Arc::new(AtomicBool::new(false));
    let flag = Arc::clone(&ran);
    let host = AuthorHost::with_runner(move |_input, _cancel| {
        flag.store(true, Ordering::SeqCst);
        Err(DraftError::MissingArtifact {
            path: PathBuf::from("/never"),
        })
    });

    let empty = host
        .start(AuthorRequest::new(plain.clone(), "   \n\t"))
        .expect_err("an empty description spawns nothing");
    assert!(
        matches!(empty, AuthorStartError::EmptyDescription),
        "{empty}"
    );
    assert!(
        empty.to_string().contains("description is required"),
        "{empty}"
    );

    let missing = host
        .start(AuthorRequest::new(
            scratch.path().join("missing"),
            "Draft a flow.",
        ))
        .expect_err("a missing target spawns nothing");
    assert!(
        matches!(missing, AuthorStartError::InvalidRepository { .. }),
        "{missing}"
    );

    let not_a_folder = host
        .start(AuthorRequest::new(plain.join("file.txt"), "Draft a flow."))
        .expect_err("a file target spawns nothing");
    assert!(
        matches!(not_a_folder, AuthorStartError::InvalidRepository { .. }),
        "{not_a_folder}"
    );

    host.start(AuthorRequest::new(plain.clone(), "Draft a flow."))
        .expect("the worker starts for the refusal");
    let snapshot = wait_failed(&host, &plain);
    let error = snapshot.error.as_deref().unwrap_or("");
    assert!(
        error.contains("not a git repository"),
        "a non-git folder is refused clearly: {error}"
    );
    assert!(
        !ran.load(Ordering::SeqCst),
        "no session runs for a non-git folder"
    );
    assert!(snapshot.workspace.is_none(), "no workspace is created");
    assert_eq!(
        tree_fingerprint(&plain),
        before_plain,
        "a refused non-git folder is untouched"
    );

    let fixture = Fixture::new("subdir-refusal");
    let before_repo = tree_fingerprint(&fixture.repo);
    let subdirectory = fixture.repo.join("src");
    host.start(AuthorRequest::new(subdirectory.clone(), "Draft a flow."))
        .expect("the worker starts for the subdirectory refusal");
    let snapshot = wait_for_snapshot(&host, &subdirectory, "the subdirectory refusal", |s| {
        s.phase == AuthorPhase::Failed
    });
    let error = snapshot.error.as_deref().unwrap_or("");
    assert!(
        error.contains("not the root of a git repository"),
        "a subdirectory is refused instead of run unisolated: {error}"
    );
    assert!(
        !ran.load(Ordering::SeqCst),
        "no session runs for a subdirectory target"
    );
    assert_eq!(
        tree_fingerprint(&fixture.repo),
        before_repo,
        "the repository is untouched by the refusal"
    );
}

#[test]
fn the_temporary_checkout_is_seeded_from_current_files_and_flow_and_removed() {
    let _home = hold_home();
    let fixture = Fixture::new("seeding");
    // A current working-tree edit to a tracked file, and an untracked file
    // outside `.flow/`: the first is seeded by its current contents, the
    // second is not seeded.
    fs::write(
        fixture.repo.join("README.md"),
        "probe readme — current edit\n",
    )
    .expect("current tracked edit");
    fs::write(fixture.repo.join("untracked.tmp"), "do not copy\n").expect("untracked file");
    let before = tree_fingerprint(&fixture.repo);

    struct Seen {
        target: PathBuf,
        workspace: PathBuf,
        readme: Option<String>,
        legacy_flow: Option<String>,
        extra_flow: Option<String>,
        untracked: bool,
        git_metadata: bool,
        existing: Vec<String>,
    }

    let observed: Arc<Mutex<Option<Seen>>> = Arc::new(Mutex::new(None));
    let sink = Arc::clone(&observed);
    let host = AuthorHost::with_runner(move |input, _cancel| {
        let seen = Seen {
            target: input.target.clone(),
            workspace: input.workspace.clone(),
            readme: fs::read_to_string(input.workspace.join("README.md")).ok(),
            legacy_flow: fs::read_to_string(input.workspace.join(".flow/workflow.toml")).ok(),
            extra_flow: fs::read_to_string(input.workspace.join(".flow/extra.toml")).ok(),
            untracked: input.workspace.join("untracked.tmp").exists(),
            git_metadata: input.workspace.join(".git").exists(),
            existing: input
                .existing
                .flows
                .iter()
                .map(|flow| flow.id.clone())
                .collect(),
        };
        *lock(&sink) = Some(seen);
        Err(DraftError::MissingArtifact {
            path: PathBuf::from("/never"),
        })
    });

    host.start(host_request(&fixture.repo, "Draft from current files."))
        .expect("the worker starts");
    let snapshot = wait_failed(&host, &fixture.repo);
    let seen = lock(&observed)
        .take()
        .expect("the runner saw the workspace");

    assert_eq!(seen.target, fixture.repo);
    assert_eq!(
        seen.readme.as_deref(),
        Some("probe readme — current edit\n"),
        "the checkout gets the tracked file's current working-tree contents"
    );
    assert!(
        seen.legacy_flow
            .as_deref()
            .is_some_and(|text| text.contains("name = \"existing\"")),
        "the tracked legacy flow is seeded"
    );
    assert!(
        seen.extra_flow
            .as_deref()
            .is_some_and(|text| text.contains("name = \"extra\"")),
        "a current untracked .flow file is seeded"
    );
    assert!(
        !seen.untracked,
        "an untracked file outside .flow/ is not part of the seeded checkout"
    );
    assert!(
        !seen.git_metadata,
        "no target git metadata is copied into the workspace"
    );
    assert_eq!(
        seen.existing,
        vec!["existing".to_owned(), "extra".to_owned()],
        "the prompt context is the target's discovered flow set"
    );
    assert!(
        !seen.workspace.starts_with(&fixture.repo),
        "the workspace is outside the target repository"
    );
    assert_eq!(
        snapshot.workspace.as_deref(),
        Some(seen.workspace.as_path()),
        "the snapshot names the workspace it used"
    );
    assert!(
        !seen.workspace.exists(),
        "the workspace is removed after the session error"
    );
    assert_eq!(
        tree_fingerprint(&fixture.repo),
        before,
        "the target (including its untracked files) is unchanged"
    );
}

#[test]
fn a_late_result_after_cancel_is_discarded_and_cleaned_up() {
    let _home = hold_home();
    let fixture = Fixture::new("late-result");
    let before = tree_fingerprint(&fixture.repo);
    let started = Arc::new(AtomicBool::new(false));
    let flag = Arc::clone(&started);
    let late = draft_for("late-draft");
    let host = AuthorHost::with_runner(move |_input, cancel| {
        flag.store(true, Ordering::SeqCst);
        while !cancel.is_cancelled() {
            thread::sleep(Duration::from_millis(5));
        }
        Ok(late.clone())
    });

    host.start(host_request(&fixture.repo, "Draft something slow."))
        .expect("the worker starts");
    wait_until("the runner to start", Duration::from_secs(5), || {
        started.load(Ordering::SeqCst)
    });
    let active = wait_for_snapshot(&host, &fixture.repo, "the generating phase", |snapshot| {
        snapshot.phase == AuthorPhase::Generating
    });
    let workspace = active.workspace.clone().expect("workspace path");
    assert!(workspace.exists());

    host.cancel(&fixture.repo).expect("cancel is accepted");
    let snapshot = wait_cancelled(&host, &fixture.repo);
    assert!(
        snapshot.draft.is_none(),
        "a result that arrives after cancel is never shown: {:?}",
        snapshot.draft
    );
    assert!(
        snapshot
            .error
            .as_deref()
            .unwrap_or("")
            .contains("cancelled"),
        "{:?}",
        snapshot.error
    );
    assert!(!workspace.exists(), "the workspace is removed after cancel");
    assert_eq!(tree_fingerprint(&fixture.repo), before);
    host.shutdown_within(Duration::from_secs(1));
}

#[test]
fn a_target_change_during_drafting_fails_the_draft() {
    let _home = hold_home();
    let fixture = Fixture::new("target-change");
    let before = tree_fingerprint(&fixture.repo);
    let draft = draft_for("changed-draft");
    let host = AuthorHost::with_runner(move |input, _cancel| {
        fs::write(input.target.join("README.md"), "changed by a session\n")
            .expect("simulate a session writing the target");
        Ok(draft.clone())
    });

    host.start(host_request(&fixture.repo, "Draft a flow."))
        .expect("the worker starts");
    let snapshot = wait_failed(&host, &fixture.repo);
    assert!(
        snapshot.draft.is_none(),
        "no draft is returned over a changed target"
    );
    let error = snapshot.error.as_deref().unwrap_or("");
    assert!(
        error.contains("changed while the draft was being generated"),
        "the target change is named: {error}"
    );
    assert!(
        error.contains("fingerprint changed"),
        "the verification detail is shown: {error}"
    );
    let workspace = snapshot.workspace.clone().expect("workspace path");
    assert!(!workspace.exists(), "the workspace is still cleaned up");
    assert_ne!(
        tree_fingerprint(&fixture.repo),
        before,
        "the probe confirms the simulated write landed"
    );
}

#[test]
fn session_and_workspace_cleanup_warnings_are_surfaced() {
    let _home = hold_home();

    // Session teardown warnings travel with the validated draft.
    let fixture = Fixture::new("session-warnings");
    let mut draft = draft_for("warned-draft");
    draft.cleanup_warnings = vec!["unsubscribe failed: the probe refused it".to_owned()];
    let host = AuthorHost::with_runner(move |_input, _cancel| Ok(draft.clone()));
    host.start(host_request(&fixture.repo, "Draft a flow."))
        .expect("the worker starts");
    let snapshot = wait_done(&host, &fixture.repo);
    assert!(
        snapshot
            .cleanup_warnings
            .iter()
            .any(|warning| warning.contains("unsubscribe failed")),
        "the session cleanup warning is surfaced: {:?}",
        snapshot.cleanup_warnings
    );
    let draft = snapshot.draft.expect("a validated draft is still offered");
    assert!(
        draft
            .cleanup_warnings
            .iter()
            .any(|warning| warning.contains("unsubscribe failed")),
        "the draft carries its cleanup warning"
    );
    assert!(!snapshot.workspace.expect("workspace").exists());
    host.shutdown_within(Duration::from_secs(1));

    // A workspace that cannot be removed is reported with the draft, not
    // silently ignored.
    let fixture = Fixture::new("workspace-warnings");
    let before = tree_fingerprint(&fixture.repo);
    let leftover: Arc<Mutex<Option<PathBuf>>> = Arc::new(Mutex::new(None));
    let sink = Arc::clone(&leftover);
    let draft = draft_for("leftover-draft");
    let host = AuthorHost::with_runner(move |input, _cancel| {
        fs::remove_dir_all(&input.workspace).expect("remove the generated workspace directory");
        fs::write(&input.workspace, "left behind\n").expect("leave a file at the workspace path");
        *lock(&sink) = Some(input.workspace.clone());
        Ok(draft.clone())
    });
    host.start(host_request(&fixture.repo, "Draft a flow."))
        .expect("the worker starts");
    let snapshot = wait_done(&host, &fixture.repo);
    assert!(
        snapshot.draft.is_some(),
        "the validated draft survives a cleanup warning"
    );
    assert!(
        snapshot
            .cleanup_warnings
            .iter()
            .any(|warning| warning.contains("could not remove the temporary draft workspace")),
        "the workspace cleanup failure is surfaced: {:?}",
        snapshot.cleanup_warnings
    );
    let leftover = lock(&leftover).take().expect("the runner left a file");
    assert!(
        leftover.exists(),
        "the probe confirms the cleanup failed as simulated"
    );
    let _ = fs::remove_file(&leftover);
    assert_eq!(
        tree_fingerprint(&fixture.repo),
        before,
        "the target is untouched even when workspace cleanup fails"
    );
    host.shutdown_within(Duration::from_secs(1));
}

#[test]
fn the_app_quit_guard_cancels_and_cleans_up_every_authoring_worker() {
    let _home = hold_home();
    let first = Fixture::new("quit-first");
    let second = Fixture::new("quit-second");
    let before_first = tree_fingerprint(&first.repo);
    let before_second = tree_fingerprint(&second.repo);
    let started = Arc::new(AtomicUsize::new(0));
    let count = Arc::clone(&started);
    let host = Arc::new(AuthorHost::with_runner(move |_input, cancel| {
        count.fetch_add(1, Ordering::SeqCst);
        while !cancel.is_cancelled() {
            thread::sleep(Duration::from_millis(5));
        }
        Err(DraftError::Cancelled {
            detail: " while the app was quitting".to_owned(),
            cleanup: String::new(),
        })
    }));

    host.start(host_request(&first.repo, "First flow."))
        .expect("the first worker starts");
    host.start(host_request(&second.repo, "Second flow."))
        .expect("the second worker starts");
    wait_until("both workers to start", Duration::from_secs(5), || {
        started.load(Ordering::SeqCst) == 2
    });
    let workspaces: Vec<PathBuf> = [&first.repo, &second.repo]
        .into_iter()
        .filter_map(|repo| host.snapshot(repo).and_then(|snapshot| snapshot.workspace))
        .collect();
    assert_eq!(workspaces.len(), 2);
    for workspace in &workspaces {
        assert!(workspace.exists(), "the workspace exists while generating");
        assert!(
            !workspace.starts_with(&first.repo) && !workspace.starts_with(&second.repo),
            "workspaces are outside both targets"
        );
    }

    // The app quit path: dropping the guard runs `Quit::run`, which stops the
    // run host and then cancels/joins every authoring worker.
    let guard = window_guard_with_author(None, Arc::new(Host::new()), Arc::clone(&host));
    drop(guard);

    for repo in [&first.repo, &second.repo] {
        let snapshot = host.snapshot(repo).expect("a snapshot after quit");
        assert_eq!(
            snapshot.phase,
            AuthorPhase::Cancelled,
            "quit cancels the worker: {snapshot:?}"
        );
        assert!(snapshot.draft.is_none());
        assert!(
            snapshot.finished.is_some(),
            "the worker published a finish time"
        );
    }
    for workspace in &workspaces {
        assert!(
            !workspace.exists(),
            "quit removed the temporary workspace `{}`",
            workspace.display()
        );
    }
    assert_eq!(
        tree_fingerprint(&first.repo),
        before_first,
        "the first target is untouched by quit"
    );
    assert_eq!(
        tree_fingerprint(&second.repo),
        before_second,
        "the second target is untouched by quit"
    );
    host.shutdown_within(Duration::from_secs(1));
}

// ---------------------------------------------------------------------------
// The injectable API a fake composer/UI drives.
// ---------------------------------------------------------------------------

struct FakeAuthorHost {
    state: Mutex<FakeAuthorState>,
}

struct FakeAuthorState {
    starts: Vec<AuthorRequest>,
    cancels: Vec<PathBuf>,
    snapshots: BTreeMap<PathBuf, AuthorSnapshot>,
    shutdowns: usize,
}

impl FakeAuthorHost {
    fn new() -> Self {
        Self {
            state: Mutex::new(FakeAuthorState {
                starts: Vec::new(),
                cancels: Vec::new(),
                snapshots: BTreeMap::new(),
                shutdowns: 0,
            }),
        }
    }

    fn finish(&self, repo: &Path, draft: Draft) {
        let mut state = lock(&self.state);
        let snapshot = state
            .snapshots
            .get_mut(repo)
            .expect("a fake draft for that repo");
        snapshot.phase = AuthorPhase::Done;
        snapshot.draft = Some(draft);
        snapshot.error = None;
        snapshot.finished = Some("fake-finished".to_owned());
    }

    fn starts(&self) -> Vec<AuthorRequest> {
        lock(&self.state).starts.clone()
    }

    fn cancels(&self) -> Vec<PathBuf> {
        lock(&self.state).cancels.clone()
    }

    fn shutdowns(&self) -> usize {
        lock(&self.state).shutdowns
    }
}

impl Authoring for FakeAuthorHost {
    fn start(&self, request: AuthorRequest) -> Result<(), AuthorStartError> {
        let target = request.target.clone();
        let mut state = lock(&self.state);
        if request.description.trim().is_empty() {
            return Err(AuthorStartError::EmptyDescription);
        }
        if let Some(existing) = state.snapshots.get(&target)
            && existing.is_active()
        {
            return Err(AuthorStartError::Busy {
                repo: target,
                phase: existing.phase,
            });
        }
        let snapshot = AuthorSnapshot {
            repo: target.clone(),
            phase: AuthorPhase::Generating,
            workspace: Some(PathBuf::from("/tmp/fake-author-workspace")),
            based_on: request.example.as_ref().map(ExampleFlow::label),
            draft: None,
            error: None,
            cleanup_warnings: Vec::new(),
            started: "fake-started".to_owned(),
            finished: None,
        };
        state.starts.push(request);
        state.snapshots.insert(target, snapshot);
        Ok(())
    }

    fn cancel(&self, repo: &Path) -> Result<(), String> {
        let mut state = lock(&self.state);
        let Some(snapshot) = state.snapshots.get_mut(repo) else {
            return Err("no fake draft for that repository".to_owned());
        };
        if !snapshot.is_active() {
            return Err("the fake draft already finished".to_owned());
        }
        snapshot.phase = AuthorPhase::Cancelled;
        snapshot.error = Some("draft generation was cancelled in the fake host".to_owned());
        snapshot.draft = None;
        snapshot.finished = Some("fake-finished".to_owned());
        state.cancels.push(repo.to_path_buf());
        Ok(())
    }

    fn snapshot(&self, repo: &Path) -> Option<AuthorSnapshot> {
        lock(&self.state).snapshots.get(repo).cloned()
    }

    fn snapshots(&self) -> Vec<AuthorSnapshot> {
        lock(&self.state).snapshots.values().cloned().collect()
    }

    fn shutdown(&self) {
        lock(&self.state).shutdowns += 1;
    }
}

/// A minimal fake composer: it knows only the `Authoring` trait and never a
/// door, a companion or a model.
struct FakeComposer {
    host: Arc<dyn Authoring>,
    repo: PathBuf,
}

impl FakeComposer {
    fn new(host: Arc<dyn Authoring>, repo: PathBuf) -> Self {
        Self { host, repo }
    }

    fn generate(&self, description: &str, example: Option<ExampleFlow>) -> Result<(), String> {
        let mut request = AuthorRequest::new(self.repo.clone(), description);
        if let Some(example) = example {
            request = request.with_example(example);
        }
        self.host.start(request).map_err(|error| error.to_string())
    }

    fn snapshot(&self) -> Option<AuthorSnapshot> {
        self.host.snapshot(&self.repo)
    }

    fn phase(&self) -> Option<AuthorPhase> {
        self.snapshot().map(|snapshot| snapshot.phase)
    }

    fn cancel(&self) -> Result<(), String> {
        self.host.cancel(&self.repo)
    }
}

#[test]
fn a_fake_composer_drives_the_injectable_authoring_api_without_a_door() {
    let _home = hold_home();
    let fake = Arc::new(FakeAuthorHost::new());
    let repo = PathBuf::from("/repos/fake-demo");
    let host: Arc<dyn Authoring> = fake.clone();
    let composer = FakeComposer::new(host, repo.clone());

    assert!(
        composer.generate("   ", None).is_err(),
        "an empty prompt is refused before start"
    );
    composer
        .generate(
            "Add a lint gate.",
            Some(ExampleFlow::new("other-repo", "implement", "schema = 3\n")),
        )
        .expect("the fake host starts");
    assert_eq!(composer.phase(), Some(AuthorPhase::Generating));
    let snapshot = composer.snapshot().expect("a snapshot");
    assert_eq!(snapshot.based_on.as_deref(), Some("other-repo / implement"));
    assert!(snapshot.is_active());
    assert!(
        composer.generate("Again.", None).is_err(),
        "one draft at a time"
    );
    assert_eq!(
        fake.starts().len(),
        1,
        "the refused second start was not recorded"
    );

    let draft = draft_for("fake-draft");
    fake.finish(&repo, draft);
    let snapshot = composer.snapshot().expect("the finished snapshot");
    assert_eq!(snapshot.phase, AuthorPhase::Done);
    assert_eq!(
        snapshot
            .draft
            .as_ref()
            .map(|draft| draft.workflow.name.as_str()),
        Some("fake-draft")
    );
    assert!(
        composer.cancel().is_err(),
        "a finished draft cannot be cancelled"
    );

    composer
        .generate("Another flow.", None)
        .expect("a new draft starts after the first finished");
    assert_eq!(composer.phase(), Some(AuthorPhase::Generating));
    composer.cancel().expect("the fake host cancels");
    assert_eq!(composer.phase(), Some(AuthorPhase::Cancelled));
    assert!(composer.snapshot().expect("snapshot").draft.is_none());
    assert_eq!(fake.cancels(), vec![repo.clone()]);
    composer.host.shutdown();
    assert_eq!(
        fake.shutdowns(),
        1,
        "the composer shuts the host down through the trait"
    );
}

#[test]
fn the_real_host_is_usable_behind_the_authoring_trait() {
    let _home = hold_home();
    let fixture = Fixture::new("real-trait");
    let before = tree_fingerprint(&fixture.repo);
    let draft = draft_for("trait-draft");
    let host: Arc<dyn Authoring> = Arc::new(AuthorHost::with_runner(move |_input, _cancel| {
        Ok(draft.clone())
    }));
    let composer = FakeComposer::new(host, fixture.repo.clone());

    composer
        .generate("Make a flow through the trait.", None)
        .expect("the real host starts behind the trait");
    wait_until("the composer's draft", Duration::from_secs(5), || {
        composer.phase() == Some(AuthorPhase::Done)
    });
    let snapshot = composer.snapshot().expect("a snapshot");
    assert_eq!(
        snapshot
            .draft
            .as_ref()
            .map(|draft| draft.workflow.name.as_str()),
        Some("trait-draft")
    );
    composer.host.shutdown();
    assert!(!snapshot.workspace.expect("workspace").exists());
    assert_eq!(tree_fingerprint(&fixture.repo), before);
}

// ---------------------------------------------------------------------------
// Source-scan invariants.
// ---------------------------------------------------------------------------

/// Source lines without line comments or doc comments, as the door's scan does.
fn code_text(source: &str) -> String {
    source
        .lines()
        .filter(|line| {
            let trimmed = line.trim_start();
            !trimmed.starts_with("//") && !trimmed.starts_with('*')
        })
        .collect::<Vec<_>>()
        .join("\n")
}

#[test]
fn author_host_uses_only_the_explicit_ensure_path_and_no_forbidden_verbs() {
    let code = code_text(include_str!("../src/author_host.rs"));
    assert_eq!(
        code.matches("DoorClient::ensure_started()").count(),
        1,
        "the authoring host has one explicit ensure call"
    );
    assert!(
        code.contains("read_catalog()"),
        "the catalog is read passively after the explicit ensure"
    );
    assert!(
        !code.contains("DoorClient::local") && !code.contains("DoorClient::connect"),
        "the authoring host does not connect passively; its explicit path ensures"
    );
    assert!(
        !code.contains("warpui_kit_platform::agent::ensure_started"),
        "the ensure goes through the protocol-4 DoorClient helper, not a private spawn"
    );
    assert_eq!(
        code.matches("Command::new(").count(),
        1,
        "the authoring host spawns one kind of child, git for the isolated checkout"
    );
    assert!(code.contains("Command::new(\"git\")"));
    assert!(
        !code.contains("sibling::open"),
        "authoring never opens the Warp Agent GUI"
    );
    for forbidden in [
        "run-prompt",
        "open-workspace",
        "new-chat",
        "\"cancel\"",
        "\"run\"",
        "\"runs\"",
        "adopt",
        "recover",
    ] {
        assert!(
            !code.contains(forbidden),
            "author_host.rs must not use `{forbidden}`; the draft session is an external \
             harness session over the existing door"
        );
    }
    for forbidden in ["TcpStream", "TcpListener", "std::net"] {
        assert!(
            !code.contains(forbidden),
            "author_host.rs must not open its own network connection; found {forbidden}"
        );
    }
    // The one ensure call lives in the real runner that receives the already
    // prepared isolated workspace on the explicit Generate worker.
    let real = code
        .split("fn real_draft")
        .nth(1)
        .expect("the real runner is present");
    let body = real.split("\n}\n").next().unwrap_or(real);
    assert!(
        body.contains("DoorClient::ensure_started()"),
        "ensure is called only from the real drafting runner"
    );
}
