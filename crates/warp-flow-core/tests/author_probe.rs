//! Probe: the authoring session over an in-process fake protocol-4 door.
//!
//! The fake speaks the measured door frames: auth, `ping`, `harness start`,
//! `subscribe`, `harness create` (which pushes `session-changed` naming the
//! session), `harness send_prompt` (which pushes the turn), `harness
//! interrupt` and top-level `unsubscribe`. Every frame the client sends is
//! recorded, so the probe can assert the exact session order and that no
//! durable-run, adoption or GUI verb is used.
//!
//! There is no live Warp Agent and no model: the listener is on
//! `127.0.0.1:0`, the port is read from its own address, and each test's
//! connection is closed by the owned `DoorClient` before `draft` returns.

use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde_json::{Value, json};
use warp_flow_core::author::{
    self, DraftCancel, DraftError, DraftRequest, ExampleFlow, ExistingFlow, FlowContext,
};
use warp_flow_core::door::{CatalogHarness, CatalogModel, DoorClient, DoorTimeouts};
use warp_flow_core::flows::FlowRef;

const TOKEN: &str = "author-probe-token";
const HARNESS: &str = "dsh";
const MODEL: &str = "opencode-go/deepseek-v4.1-flash";
const SESSION: &str = "author-session-0001";

/// How the fake door ends a prompt.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Mode {
    /// Push the turn and finish with idle (twice, like the backend).
    Success,
    /// Acknowledge the prompt and push nothing: the client must hit its cap.
    Silent,
    /// Push a `session-status` `error` with a message.
    ErrorStatus,
    /// Keep pushing part snapshots so only the turn ceiling can fire.
    Streaming,
    /// Emit `subscribe-overflow` and keep emitting one after each re-subscribe,
    /// with no session progress: resubscribes run out and the client fails fast.
    Overflow,
    /// Push `busy`, then `subscribe-overflow`, while the runtime is already
    /// idle (`running: false`): reconciliation sees completion without `idle`.
    OverflowSkipsIdle,
    /// Push only `subscribe-overflow` before any session event; the session is
    /// running (`running: true`) and pushes `idle` shortly afterwards.
    OverflowThenIdlePush,
    /// Push only `subscribe-overflow` after the turn already finished; the
    /// transcript shows a completed assistant reply (`running: false`).
    OverflowCompletedBeforeProbe,
    /// Skip the `session-changed` push and push `subscribe-overflow` instead;
    /// `harness sessions` names the created session by its unique title.
    OverflowCreatePushLost,
    /// Acknowledge create but never push the session id.
    SessionPushMissing,
    /// Refuse `harness create`.
    CreateRefused,
    /// Refuse `harness send_prompt`.
    PromptRefused,
    /// Refuse `harness interrupt`.
    InterruptRefused,
    /// Refuse the session's own `unsubscribe` (after the harness one succeeds).
    UnsubscribeRefused,
    /// Refuse the session's own `unsubscribe` and then stay silent, so a
    /// timeout reports both teardown failures.
    UnsubscribeRefusedSilent,
}

/// One request the fake received, in order (the handshake ping is not kept).
#[derive(Debug, Clone)]
struct Recorded {
    cmd: String,
    method: Option<String>,
    frame: Value,
}

impl Recorded {
    /// The command and, for a `harness` call, its method.
    fn label(&self) -> String {
        match &self.method {
            Some(method) => format!("{}:{method}", self.cmd),
            None => self.cmd.clone(),
        }
    }

    /// The `params` object of a `harness` call, or null.
    fn params(&self) -> &Value {
        static NULL: Value = Value::Null;
        self.frame.get("params").unwrap_or(&NULL)
    }

    /// The `subscription` of a top-level subscribe/unsubscribe frame.
    fn subscription(&self) -> Option<&str> {
        self.frame.get("subscription").and_then(Value::as_str)
    }
}

/// In-process NDJSON door on a kernel-assigned loopback port.
struct FakeDoor {
    port: u16,
    records: Arc<Mutex<Vec<Recorded>>>,
    prompt_sent: Arc<AtomicBool>,
    accepted: Arc<AtomicUsize>,
    closed: Arc<AtomicUsize>,
    stop: Arc<AtomicBool>,
    handle: Option<JoinHandle<()>>,
}

const HARNESS_V1: &str = "opencode";

impl FakeDoor {
    /// Start a fake door serving `mode`, optionally writing `artifact` into
    /// the draft workspace when the prompt is accepted.
    fn start(mode: Mode, artifact: Option<(PathBuf, String)>) -> Self {
        Self::start_for(mode, artifact, HARNESS)
    }

    /// Start a fake door serving a specific harness id as well as `mode`.
    fn start_for(mode: Mode, artifact: Option<(PathBuf, String)>, harness: &'static str) -> Self {
        let listener = TcpListener::bind(("127.0.0.1", 0)).expect("bind the fake door");
        let port = listener
            .local_addr()
            .expect("the fake door has an address")
            .port();
        listener.set_nonblocking(true).expect("a pollable listener");
        let records = Arc::new(Mutex::new(Vec::new()));
        let prompt_sent = Arc::new(AtomicBool::new(false));
        let accepted = Arc::new(AtomicUsize::new(0));
        let closed = Arc::new(AtomicUsize::new(0));
        let stop = Arc::new(AtomicBool::new(false));

        let thread_records = Arc::clone(&records);
        let thread_prompt = Arc::clone(&prompt_sent);
        let thread_accepted = Arc::clone(&accepted);
        let thread_closed = Arc::clone(&closed);
        let thread_stop = Arc::clone(&stop);
        let handle = thread::Builder::new()
            .name("fake-author-door".to_owned())
            .spawn(move || {
                while !thread_stop.load(Ordering::SeqCst) {
                    match listener.accept() {
                        Ok((stream, _)) => {
                            if stream.set_nonblocking(false).is_ok() {
                                thread_accepted.fetch_add(1, Ordering::SeqCst);
                                let records = Arc::clone(&thread_records);
                                let prompt_sent = Arc::clone(&thread_prompt);
                                let closed = Arc::clone(&thread_closed);
                                let artifact = artifact.clone();
                                let _ = thread::Builder::new()
                                    .name("fake-author-connection".to_owned())
                                    .spawn(move || {
                                        serve(
                                            stream,
                                            &records,
                                            &prompt_sent,
                                            mode,
                                            artifact,
                                            harness,
                                        );
                                        closed.fetch_add(1, Ordering::SeqCst);
                                    });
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
            prompt_sent,
            accepted,
            closed,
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

    fn prompt_sent(&self) -> Arc<AtomicBool> {
        Arc::clone(&self.prompt_sent)
    }

    fn connections_closed(&self) -> bool {
        let accepted = self.accepted.load(Ordering::SeqCst);
        accepted > 0 && self.closed.load(Ordering::SeqCst) >= accepted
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

/// One connection: auth, then answer or push for every request until EOF.
fn serve(
    stream: TcpStream,
    records: &Arc<Mutex<Vec<Recorded>>>,
    prompt_sent: &Arc<AtomicBool>,
    mode: Mode,
    artifact: Option<(PathBuf, String)>,
    harness: &'static str,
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
    let provided = serde_json::from_str::<Value>(line.trim())
        .ok()
        .and_then(|frame| frame.get("auth").and_then(Value::as_str).map(str::to_owned));
    let authenticated = provided.as_deref() == Some(TOKEN);
    if send(&mut writer, &json!({"ok": authenticated})).is_err() || !authenticated {
        return;
    }

    let mut subscription: Option<String> = None;
    let mut created_title: Option<String> = None;
    let running = Arc::new(AtomicBool::new(false));
    let stream_stop = Arc::new(AtomicBool::new(false));
    loop {
        line.clear();
        match reader.read_line(&mut line) {
            Ok(0) => break,
            Ok(_) => {}
            Err(_) => break,
        }
        let Ok(frame) = serde_json::from_str::<Value>(line.trim()) else {
            break;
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
                .and_then(|()| {
                    if mode == Mode::Overflow {
                        send(
                            &mut writer,
                            &json!({"event": "subscribe-overflow", "error": "event stream lagged; resubscribe"}),
                        )
                    } else {
                        Ok(())
                    }
                })
            }
            ("unsubscribe", _) => {
                let requested = frame.get("subscription").and_then(Value::as_str);
                let refuse = matches!(
                    mode,
                    Mode::UnsubscribeRefused | Mode::UnsubscribeRefusedSilent
                ) && requested
                    .is_some_and(|id| id.starts_with("warp-flow-author-session"));
                if refuse {
                    send(
                        &mut writer,
                        &json!({
                            "id": id,
                            "ok": false,
                            "error": "the probe refuses the session unsubscribe",
                        }),
                    )
                } else {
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
            }
            ("harness", Some("create")) => match mode {
                Mode::CreateRefused => send(
                    &mut writer,
                    &json!({"id": id, "ok": false, "error": "the probe refuses create"}),
                ),
                Mode::SessionPushMissing => send(
                    &mut writer,
                    &json!({
                        "id": id,
                        "ok": true,
                        "title": params.get("title").cloned().unwrap_or(Value::Null),
                        "directory": params.get("directory").cloned().unwrap_or(Value::Null),
                    }),
                ),
                Mode::OverflowCreatePushLost => {
                    created_title = params
                        .get("title")
                        .and_then(Value::as_str)
                        .map(str::to_owned);
                    send(
                        &mut writer,
                        &json!({
                            "id": id,
                            "ok": true,
                            "title": params.get("title").cloned().unwrap_or(Value::Null),
                            "directory": params.get("directory").cloned().unwrap_or(Value::Null),
                        }),
                    )
                    .and_then(|()| {
                        send(
                            &mut writer,
                            &json!({"event": "subscribe-overflow", "error": "event stream lagged; resubscribe"}),
                        )
                    })
                }
                _ => {
                    let title = params.get("title").cloned().unwrap_or(Value::Null);
                    created_title = title.as_str().map(str::to_owned);
                    push_event(
                        &mut writer,
                        "session-changed",
                        json!({"title": title.clone(), "parent": null, "agent": null}),
                        subscription.as_deref().unwrap_or_default(),
                        harness,
                    )
                    .and_then(|()| {
                        send(
                            &mut writer,
                            &json!({
                                "id": id,
                                "ok": true,
                                "title": title,
                                "directory": params.get("directory").cloned().unwrap_or(Value::Null),
                            }),
                        )
                    })
                }
            },
            ("harness", Some("send_prompt")) => {
                prompt_sent.store(true, Ordering::SeqCst);
                if matches!(mode, Mode::PromptRefused) {
                    send(
                        &mut writer,
                        &json!({"id": id, "ok": false, "error": "the probe refuses the prompt"}),
                    )
                } else {
                    let sub = subscription.clone().unwrap_or_default();
                    send(&mut writer, &json!({"id": id, "ok": true})).and_then(|()| {
                        if let Some((path, contents)) = &artifact {
                            if let Some(parent) = path.parent() {
                                let _ = fs::create_dir_all(parent);
                            }
                            let _ = fs::write(path, contents);
                        }
                        push_turn(&mut writer, mode, &sub, &stream_stop, harness, &running)
                    })
                }
            }
            ("harness", Some("interrupt")) => {
                stream_stop.store(true, Ordering::SeqCst);
                if matches!(mode, Mode::InterruptRefused) {
                    send(
                        &mut writer,
                        &json!({"id": id, "ok": false, "error": "the probe refuses interrupt"}),
                    )
                } else {
                    send(&mut writer, &json!({"id": id, "ok": true}))
                }
            }
            ("harness", Some("stop")) => send(&mut writer, &json!({"id": id, "ok": true})),
            ("harness", Some("session")) => send(
                &mut writer,
                &json!({
                    "id": id,
                    "ok": true,
                    "session": SESSION,
                    "running": running.load(Ordering::SeqCst),
                }),
            ),
            ("harness", Some("sessions")) => {
                let sessions = if mode == Mode::OverflowCreatePushLost {
                    json!([{
                        "id": SESSION,
                        "session": SESSION,
                        "title": created_title.clone().unwrap_or_default(),
                        "harness": harness,
                        "running": running.load(Ordering::SeqCst),
                        "created_ms": 1,
                    }])
                } else {
                    json!([])
                };
                send(
                    &mut writer,
                    &json!({"id": id, "ok": true, "sessions": sessions}),
                )
            }
            ("harness", Some("transcript")) => {
                let messages = if mode == Mode::OverflowCompletedBeforeProbe {
                    json!([
                        {"message": {"id": "m-user", "role": "user", "completed_ms": 10, "error": null}, "parts": []},
                        {"message": {"id": "m-assistant", "role": "assistant", "completed_ms": 20, "error": null}, "parts": [{"id": "p1", "payload": {"kind": "text", "text": "drafted"}}]}
                    ])
                } else {
                    json!([])
                };
                send(
                    &mut writer,
                    &json!({"id": id, "ok": true, "messages": messages}),
                )
            }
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
            break;
        }
    }
    stream_stop.store(true, Ordering::SeqCst);
}

/// The prompt turn's pushes for one mode.
fn push_turn(
    stream: &mut TcpStream,
    mode: Mode,
    subscription: &str,
    stream_stop: &Arc<AtomicBool>,
    harness: &'static str,
    running: &Arc<AtomicBool>,
) -> std::io::Result<()> {
    match mode {
        Mode::Silent => Ok(()),
        Mode::ErrorStatus => {
            running.store(true, Ordering::SeqCst);
            push_event(
                stream,
                "session-status",
                json!({"state": "busy"}),
                subscription,
                harness,
            )?;
            running.store(false, Ordering::SeqCst);
            push_event(
                stream,
                "session-status",
                json!({"state": "error", "message": "the probe model failed"}),
                subscription,
                harness,
            )
        }
        Mode::Streaming => {
            running.store(true, Ordering::SeqCst);
            push_event(
                stream,
                "session-status",
                json!({"state": "busy"}),
                subscription,
                harness,
            )?;
            let mut writer = stream.try_clone()?;
            let sub = subscription.to_owned();
            let stop = Arc::clone(stream_stop);
            let _ = thread::Builder::new()
                .name("fake-author-stream".to_owned())
                .spawn(move || {
                    let mut step = 0_u64;
                    while !stop.load(Ordering::SeqCst) {
                        thread::sleep(Duration::from_millis(10));
                        step += 1;
                        if push_event(
                            &mut writer,
                            "part",
                            json!({
                                "id": format!("part-{step}"),
                                "message_id": "assistant",
                                "payload": {"kind": "text", "text": format!("working {step}")},
                            }),
                            &sub,
                            harness,
                        )
                        .is_err()
                        {
                            break;
                        }
                    }
                });
            Ok(())
        }
        Mode::Overflow => {
            running.store(false, Ordering::SeqCst);
            send(
                stream,
                &json!({"event": "subscribe-overflow", "error": "event stream lagged; resubscribe"}),
            )
        }
        Mode::OverflowSkipsIdle => {
            running.store(true, Ordering::SeqCst);
            push_event(
                stream,
                "session-status",
                json!({"state": "busy"}),
                subscription,
                harness,
            )?;
            // The turn finished on the runtime, but its `idle` push was lost.
            running.store(false, Ordering::SeqCst);
            send(
                stream,
                &json!({"event": "subscribe-overflow", "error": "event stream lagged; resubscribe"}),
            )
        }
        Mode::OverflowThenIdlePush => {
            running.store(true, Ordering::SeqCst);
            send(
                stream,
                &json!({"event": "subscribe-overflow", "error": "event stream lagged; resubscribe"}),
            )?;
            let mut writer = stream.try_clone()?;
            let running = Arc::clone(running);
            let sub = subscription.to_owned();
            let stop = Arc::clone(stream_stop);
            let _ = thread::Builder::new()
                .name("fake-author-late-idle".to_owned())
                .spawn(move || {
                    thread::sleep(Duration::from_millis(60));
                    if !stop.load(Ordering::SeqCst) {
                        running.store(false, Ordering::SeqCst);
                        let _ = push_event(
                            &mut writer,
                            "session-status",
                            json!({"state": "idle"}),
                            &sub,
                            harness,
                        );
                    }
                });
            Ok(())
        }
        Mode::OverflowCompletedBeforeProbe => {
            running.store(false, Ordering::SeqCst);
            send(
                stream,
                &json!({"event": "subscribe-overflow", "error": "event stream lagged; resubscribe"}),
            )
        }
        Mode::InterruptRefused | Mode::UnsubscribeRefusedSilent => Ok(()),
        Mode::SessionPushMissing | Mode::CreateRefused | Mode::PromptRefused => Ok(()),
        _ => {
            running.store(true, Ordering::SeqCst);
            push_event(
                stream,
                "session-status",
                json!({"state": "busy"}),
                subscription,
                harness,
            )?;
            // The backend broadcasts some statuses twice.
            push_event(
                stream,
                "session-status",
                json!({"state": "busy"}),
                subscription,
                harness,
            )?;
            push_event(
                stream,
                "message",
                json!({"id": "msg-user", "role": "user"}),
                subscription,
                harness,
            )?;
            push_event(
                stream,
                "part",
                json!({
                    "id": "p-user",
                    "message_id": "msg-user",
                    "payload": {"kind": "text", "text": "the prompt"},
                }),
                subscription,
                harness,
            )?;
            push_event(
                stream,
                "message",
                json!({"id": "msg-assistant", "role": "assistant"}),
                subscription,
                harness,
            )?;
            push_event(
                stream,
                "part",
                json!({
                    "id": "p-assistant",
                    "message_id": "msg-assistant",
                    "payload": {"kind": "text", "text": "drafted"},
                }),
                subscription,
                harness,
            )?;
            running.store(false, Ordering::SeqCst);
            push_event(
                stream,
                "session-status",
                json!({"state": "idle"}),
                subscription,
                harness,
            )?;
            push_event(
                stream,
                "session-status",
                json!({"state": "idle"}),
                subscription,
                harness,
            )
        }
    }
}

fn push_event(
    stream: &mut TcpStream,
    kind: &str,
    data: Value,
    subscription: &str,
    harness: &str,
) -> std::io::Result<()> {
    send(
        stream,
        &json!({
            "event": "harness-event",
            "harness": harness,
            "type": kind,
            "session": SESSION,
            "data": data,
            "subscription": subscription,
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

/// A unique directory under the system temp directory, removed on drop.
struct Scratch {
    path: PathBuf,
}

impl Scratch {
    fn new(name: &str) -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        let path = std::env::temp_dir().join(format!(
            "warp-flow-author-probe-{name}-{}-{nanos}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = fs::remove_dir_all(&path);
        fs::create_dir_all(&path).expect("create the scratch directory");
        Self { path }
    }

    fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

fn catalog() -> Vec<CatalogHarness> {
    vec![
        CatalogHarness {
            id: "dsh".to_owned(),
            label: "DeepSeek (dsh)".to_owned(),
            available: true,
            managed: true,
            models: vec![CatalogModel {
                key: MODEL.to_owned(),
                variants: vec!["low".to_owned(), "high".to_owned(), "max".to_owned()],
            }],
            agents: Vec::new(),
        },
        CatalogHarness {
            id: "opencode-v2".to_owned(),
            label: "opencode v2".to_owned(),
            available: true,
            managed: false,
            models: vec![CatalogModel {
                key: "opencode-v2/free-model".to_owned(),
                variants: Vec::new(),
            }],
            agents: Vec::new(),
        },
    ]
}

fn flow_toml(name: &str, revision: u32) -> String {
    format!(
        r#"schema = 3
name = "{name}"
revision = {revision}

[[step]]
id = "code"
kind = "harness"
skill = "code"
harness = "{HARNESS}"
model = "{MODEL}"
"#
    )
}

fn flow_toml_v1(name: &str, revision: u32) -> String {
    flow_toml(name, revision).replace(
        &format!("harness = \"{HARNESS}\""),
        &format!("harness = \"{HARNESS_V1}\""),
    )
}

fn opencode_v1_request(scratch: &Scratch) -> DraftRequest {
    let mut request = draft_request(scratch);
    request.catalog = vec![CatalogHarness {
        id: HARNESS_V1.to_owned(),
        label: "opencode".to_owned(),
        available: true,
        managed: true,
        models: vec![CatalogModel {
            key: MODEL.to_owned(),
            variants: vec!["low".to_owned()],
        }],
        agents: Vec::new(),
    }];
    request
}

/// A request with sibling target and workspace directories, an example and an
/// existing target flow.
fn draft_request(scratch: &Scratch) -> DraftRequest {
    let target = scratch.path().join("target");
    let workspace = scratch.path().join("draft");
    fs::create_dir_all(target.join(".flow")).expect("target .flow");
    fs::write(target.join(".flow/workflow.toml"), flow_toml("existing", 4)).expect("target flow");
    fs::create_dir_all(workspace.join(".flow")).expect("draft .flow");

    let mut request = DraftRequest::new(
        target.clone(),
        "Add lint gates and a review pass to the pipeline.",
        workspace,
    );
    request.example = Some(ExampleFlow::new(
        "other-repo",
        "sample-flow",
        "schema = 3\nname = \"example-marker\"\nrevision = 1\n",
    ));
    request.existing = FlowContext {
        flows: vec![ExistingFlow {
            id: "existing".to_owned(),
            path: target.join(".flow/workflow.toml"),
            source: FlowRef::Legacy,
            problem: None,
        }],
    };
    request.catalog = catalog();
    request.timeouts = DoorTimeouts {
        session: Duration::from_millis(400),
        idle: Duration::from_millis(200),
        turn: Duration::from_millis(1200),
    };
    request
}

fn connect(fake: &FakeDoor) -> DoorClient {
    DoorClient::connect(fake.port(), TOKEN).expect("connect to the fake door")
}

/// Wait briefly for the fake's server loop to notice the client's close.
fn wait_closed(fake: &FakeDoor) {
    let deadline = Instant::now() + Duration::from_secs(2);
    while !fake.connections_closed() {
        assert!(
            Instant::now() < deadline,
            "the drafting connection was not closed; records: {:?}",
            fake.records()
                .iter()
                .map(Recorded::label)
                .collect::<Vec<_>>()
        );
        thread::sleep(Duration::from_millis(5));
    }
}

/// Assert no captured request used a durable-run, adoption, GUI or cancel verb.
fn assert_no_forbidden_requests(records: &[Recorded]) {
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
            records.iter().all(|record| {
                record.cmd != forbidden && record.method.as_deref() != Some(forbidden)
            }),
            "the drafting session must never send `{forbidden}`: {records:?}"
        );
    }
}

/// The sorted keys of a JSON object.
fn keys(value: &Value) -> Vec<String> {
    let mut keys: Vec<String> = value
        .as_object()
        .map(|object| object.keys().cloned().collect())
        .unwrap_or_default();
    keys.sort_unstable();
    keys
}

fn label(records: &[Recorded]) -> Vec<String> {
    records.iter().map(Recorded::label).collect()
}

#[test]
fn a_draft_follows_the_established_session_order_and_returns_a_validated_artifact() {
    let scratch = Scratch::new("order");
    let request = draft_request(&scratch);
    // Seed the expected path in the workspace from the target flow. The
    // session must clear it and write its own artifact, not leave it accepted.
    fs::write(
        author::draft_artifact_path(&request.workspace),
        flow_toml("seeded", 3),
    )
    .expect("seed the expected path");
    let target_path = request.target.join(".flow/workflow.toml");
    let target_before = fs::read(&target_path).expect("read the target flow");

    let artifact = flow_toml("authored", 7);
    let fake = FakeDoor::start(
        Mode::Success,
        Some((author::draft_artifact_path(&request.workspace), artifact)),
    );
    let draft = author::draft(&request, connect(&fake), &DraftCancel::new())
        .expect("the draft is accepted");

    assert_eq!(draft.workflow.name, "authored");
    assert_eq!(draft.workflow.revision, 1);
    assert!(draft.toml.contains("revision = 1"), "{}", draft.toml);
    assert!(
        !draft.toml.contains("revision = 7"),
        "the model revision is ignored: {}",
        draft.toml
    );
    assert_eq!(draft.session, SESSION);
    assert_eq!(draft.based_on.as_deref(), Some("other-repo / sample-flow"));
    assert!(
        draft.cleanup_warnings.is_empty(),
        "{:?}",
        draft.cleanup_warnings
    );

    // The target repository's flow is byte-for-byte untouched.
    assert_eq!(
        fs::read(&target_path).expect("read the target flow"),
        target_before,
        "authoring never writes the target repository"
    );

    let records = fake.records();
    assert_eq!(
        label(&records),
        vec![
            "harness:start",
            "subscribe",
            "harness:create",
            "unsubscribe",
            "subscribe",
            "harness:send_prompt",
            "unsubscribe",
        ],
        "exact session order"
    );

    let workspace = request.workspace.to_string_lossy().into_owned();
    let start = records[0].params();
    assert_eq!(start.get("harness"), Some(&json!(HARNESS)));
    assert_eq!(start.get("directory"), Some(&json!(workspace)));

    // The broad subscription is harness-only and precedes create.
    assert_eq!(records[1].frame.get("harness"), Some(&json!(HARNESS)));
    assert!(records[1].frame.get("session").is_none());

    let create = records[2].params();
    assert_eq!(create.get("harness"), Some(&json!(HARNESS)));
    assert_eq!(create.get("directory"), Some(&json!(workspace)));
    assert_eq!(create.get("model"), Some(&json!(MODEL)));
    let title = create
        .get("title")
        .and_then(Value::as_str)
        .expect("a session title");
    assert!(title.starts_with("warp-flow author "), "{title}");
    assert_eq!(
        keys(create),
        ["directory", "harness", "model", "title"],
        "create carries no approval or extra field"
    );

    assert_eq!(
        records[3].subscription(),
        records[1].subscription(),
        "the broad subscription is dropped before the narrow one"
    );
    assert_eq!(records[4].frame.get("harness"), Some(&json!(HARNESS)));
    assert_eq!(records[4].frame.get("session"), Some(&json!(SESSION)));
    assert_ne!(
        records[4].subscription(),
        records[1].subscription(),
        "each subscription has its own id"
    );

    let prompt = records[5]
        .params()
        .get("text")
        .and_then(Value::as_str)
        .expect("the prompt is sent as text");
    assert!(prompt.contains("warp-flow: sampling the example flow"));
    assert!(prompt.contains("Example: the 15-step implement flow"));
    assert!(prompt.contains("Add lint gates and a review pass to the pipeline."));
    assert!(prompt.contains(&workspace));
    assert!(prompt.contains("/draft/.flow/workflow.toml"));
    assert!(prompt.contains("other-repo / sample-flow"));
    assert!(prompt.contains("example-marker"));
    assert!(prompt.contains("harness `dsh`"));
    assert!(prompt.contains(MODEL));
    assert!(
        !prompt.contains("run-prompt"),
        "the prompt does not name a durable-run verb"
    );
    let send_prompt = records[5].params();
    assert_eq!(send_prompt.get("session"), Some(&json!(SESSION)));
    assert_eq!(send_prompt.get("directory"), Some(&json!(workspace)));
    assert_eq!(send_prompt.get("model"), Some(&json!(MODEL)));
    assert_eq!(
        keys(send_prompt),
        ["directory", "harness", "model", "session", "text"],
        "send_prompt carries no variant for the default effort and no approval field"
    );
    assert_eq!(
        records[6].subscription(),
        records[4].subscription(),
        "the session subscription is dropped"
    );

    assert_no_forbidden_requests(&records);
    wait_closed(&fake);
}

#[test]
fn a_session_that_writes_nothing_cannot_pass_off_a_seeded_flow() {
    let scratch = Scratch::new("missing");
    let request = draft_request(&scratch);
    let expected = author::draft_artifact_path(&request.workspace);
    fs::write(&expected, flow_toml("seeded", 2)).expect("seed the expected path");
    let target_path = request.target.join(".flow/workflow.toml");
    let target_before = fs::read(&target_path).expect("read the target flow");

    // The session completes idle but does not write a file.
    let fake = FakeDoor::start(Mode::Success, None);
    let error = author::draft(&request, connect(&fake), &DraftCancel::new())
        .expect_err("no artifact was written");
    let text = error.to_string();
    assert!(
        matches!(error, DraftError::MissingArtifact { .. }),
        "{text}"
    );
    assert!(text.contains(".flow/workflow.toml"), "{text}");
    assert!(
        !expected.exists(),
        "the seeded copy was cleared before the session"
    );
    assert_eq!(
        fs::read(&target_path).expect("read the target flow"),
        target_before
    );
    assert!(label(&fake.records()).ends_with(&["unsubscribe".to_owned()]));
    wait_closed(&fake);
}

#[test]
fn an_invalid_artifact_is_a_typed_error_and_does_not_write_the_target() {
    let scratch = Scratch::new("invalid");
    let request = draft_request(&scratch);
    let target_path = request.target.join(".flow/workflow.toml");
    let target_before = fs::read(&target_path).expect("read the target flow");
    let bad = flow_toml("authored", 1).replace(HARNESS, "missing-harness");
    let fake = FakeDoor::start(
        Mode::Success,
        Some((author::draft_artifact_path(&request.workspace), bad)),
    );

    let error = author::draft(&request, connect(&fake), &DraftCancel::new())
        .expect_err("the artifact names an unknown harness");
    let text = error.to_string();
    assert!(matches!(error, DraftError::UnknownHarness { .. }), "{text}");
    assert!(text.contains("missing-harness"), "{text}");
    assert!(text.contains("dsh"), "{text}");
    assert_eq!(
        fs::read(&target_path).expect("read the target flow"),
        target_before
    );
    let records = fake.records();
    assert!(
        records
            .iter()
            .all(|record| record.label() != "harness:interrupt"),
        "an idle session is not interrupted"
    );
    assert_eq!(
        records
            .iter()
            .filter(|record| record.cmd == "unsubscribe")
            .count(),
        2
    );
    assert_no_forbidden_requests(&records);
    wait_closed(&fake);
}

#[test]
fn a_stalled_session_times_out_interrupts_unsubscribes_and_closes() {
    let scratch = Scratch::new("timeout");
    let mut request = draft_request(&scratch);
    request.timeouts = DoorTimeouts {
        session: Duration::from_millis(500),
        idle: Duration::from_millis(120),
        turn: Duration::from_secs(2),
    };
    let fake = FakeDoor::start(Mode::Silent, None);
    let started = Instant::now();
    let error = author::draft(&request, connect(&fake), &DraftCancel::new())
        .expect_err("the session stalls");
    let elapsed = started.elapsed();

    assert!(matches!(error, DraftError::TimedOut { .. }), "{error}");
    let text = error.to_string();
    assert!(text.contains("timed out"), "{text}");
    assert!(text.contains("no progress"), "{text}");
    assert!(
        text.contains("the session was interrupted"),
        "the cleanup names the interrupt: {text}"
    );
    assert!(
        elapsed < Duration::from_secs(5),
        "the short cap bounds the wait: {elapsed:?}"
    );

    let records = fake.records();
    let labels = label(&records);
    assert!(
        labels.contains(&"harness:interrupt".to_owned()),
        "a timed-out session is interrupted: {labels:?}"
    );
    assert_eq!(
        records
            .iter()
            .filter(|record| record.cmd == "unsubscribe")
            .count(),
        2,
        "both subscriptions are dropped: {labels:?}"
    );
    assert_no_forbidden_requests(&records);
    wait_closed(&fake);
}

#[test]
fn the_turn_ceiling_times_out_a_streaming_session_and_interrupts_it() {
    let scratch = Scratch::new("turn");
    let mut request = draft_request(&scratch);
    request.timeouts = DoorTimeouts {
        session: Duration::from_millis(500),
        idle: Duration::from_millis(500),
        turn: Duration::from_millis(90),
    };
    let fake = FakeDoor::start(Mode::Streaming, None);
    let error = author::draft(&request, connect(&fake), &DraftCancel::new())
        .expect_err("the turn cap expires");
    let text = error.to_string();
    assert!(matches!(error, DraftError::TimedOut { .. }), "{text}");
    assert!(text.contains("turn limit"), "{text}");
    let records = fake.records();
    assert!(
        records
            .iter()
            .any(|record| record.label() == "harness:interrupt")
    );
    assert_no_forbidden_requests(&records);
    wait_closed(&fake);
}

#[test]
fn cancellation_interrupts_unsubscribes_and_closes() {
    let scratch = Scratch::new("cancel");
    let mut request = draft_request(&scratch);
    request.timeouts = DoorTimeouts {
        session: Duration::from_secs(2),
        idle: Duration::from_secs(5),
        turn: Duration::from_secs(5),
    };
    let fake = FakeDoor::start(Mode::Silent, None);
    let cancel = DraftCancel::new();
    let prompt_sent = fake.prompt_sent();
    let canceller = {
        let cancel = cancel.clone();
        thread::spawn(move || {
            let deadline = Instant::now() + Duration::from_secs(5);
            while !prompt_sent.load(Ordering::SeqCst) && Instant::now() < deadline {
                thread::sleep(Duration::from_millis(2));
            }
            assert!(
                prompt_sent.load(Ordering::SeqCst),
                "the prompt was sent before cancelling"
            );
            cancel.cancel();
        })
    };

    let error = author::draft(&request, connect(&fake), &cancel).expect_err("cancelled");
    canceller.join().expect("the canceller finishes");

    assert!(matches!(error, DraftError::Cancelled { .. }), "{error}");
    let text = error.to_string();
    assert!(text.contains("cancelled"), "{text}");
    assert!(text.contains("the session was interrupted"), "{text}");
    let records = fake.records();
    let labels = label(&records);
    assert!(
        labels.contains(&"harness:interrupt".to_owned()),
        "cancel interrupts the session: {labels:?}"
    );
    assert_eq!(
        records
            .iter()
            .filter(|record| record.cmd == "unsubscribe")
            .count(),
        2,
        "cancel drops both subscriptions: {labels:?}"
    );
    assert_no_forbidden_requests(&records);
    wait_closed(&fake);
}

#[test]
fn a_pre_cancelled_draft_sends_no_session_request() {
    let scratch = Scratch::new("precancel");
    let request = draft_request(&scratch);
    let fake = FakeDoor::start(
        Mode::Success,
        Some((
            author::draft_artifact_path(&request.workspace),
            flow_toml("authored", 1),
        )),
    );
    let cancel = DraftCancel::new();
    cancel.cancel();

    let error = author::draft(&request, connect(&fake), &cancel).expect_err("pre-cancelled");
    assert!(matches!(error, DraftError::Cancelled { .. }), "{error}");
    assert!(
        fake.records().is_empty(),
        "nothing is sent to the door: {:?}",
        label(&fake.records())
    );
    wait_closed(&fake);
}

#[test]
fn a_create_that_never_names_its_session_times_out_and_unsubscribes() {
    let scratch = Scratch::new("noid");
    let mut request = draft_request(&scratch);
    request.timeouts = DoorTimeouts {
        session: Duration::from_millis(100),
        idle: Duration::from_secs(1),
        turn: Duration::from_secs(1),
    };
    let fake = FakeDoor::start(Mode::SessionPushMissing, None);
    let error = author::draft(&request, connect(&fake), &DraftCancel::new())
        .expect_err("no session id arrives");

    assert!(matches!(error, DraftError::TimedOut { .. }), "{error}");
    let text = error.to_string();
    assert!(text.contains("no push named the new session"), "{text}");
    assert!(text.contains("could not be interrupted"), "{text}");
    let labels = label(&fake.records());
    assert_eq!(
        labels,
        vec![
            "harness:start",
            "subscribe",
            "harness:create",
            "harness:sessions",
            "unsubscribe"
        ]
    );
    assert!(
        !labels.contains(&"harness:send_prompt".to_owned()),
        "no prompt is sent before the session is named"
    );
    wait_closed(&fake);
}

#[test]
fn a_harness_error_status_fails_the_draft_and_cleans_up() {
    let scratch = Scratch::new("errorstatus");
    let request = draft_request(&scratch);
    let fake = FakeDoor::start(Mode::ErrorStatus, None);
    let error = author::draft(&request, connect(&fake), &DraftCancel::new())
        .expect_err("the harness reported an error");

    assert!(matches!(error, DraftError::Session { .. }), "{error}");
    let text = error.to_string();
    assert!(text.contains("status `error`"), "{text}");
    assert!(text.contains("the probe model failed"), "{text}");
    let records = fake.records();
    assert!(
        records
            .iter()
            .any(|record| record.label() == "harness:interrupt"),
        "the failed session is interrupted: {:?}",
        label(&records)
    );
    assert_eq!(
        records
            .iter()
            .filter(|record| record.cmd == "unsubscribe")
            .count(),
        2
    );
    wait_closed(&fake);
}

#[test]
fn a_refused_create_fails_before_a_session_exists() {
    let scratch = Scratch::new("createrefused");
    let request = draft_request(&scratch);
    let fake = FakeDoor::start(Mode::CreateRefused, None);
    let error = author::draft(&request, connect(&fake), &DraftCancel::new())
        .expect_err("create is refused");

    assert!(matches!(error, DraftError::Session { .. }), "{error}");
    let text = error.to_string();
    assert!(
        text.contains("could not create the drafting session"),
        "{text}"
    );
    assert!(text.contains("refuses create"), "{text}");
    let records = fake.records();
    assert_eq!(
        label(&records),
        vec![
            "harness:start",
            "subscribe",
            "harness:create",
            "unsubscribe"
        ]
    );
    assert!(
        records
            .iter()
            .all(|record| record.label() != "harness:interrupt"),
        "there is no session to interrupt"
    );
    wait_closed(&fake);
}

#[test]
fn a_refused_prompt_interrupts_the_session_and_unsubscribes() {
    let scratch = Scratch::new("promptrefused");
    let request = draft_request(&scratch);
    let fake = FakeDoor::start(Mode::PromptRefused, None);
    let error = author::draft(&request, connect(&fake), &DraftCancel::new())
        .expect_err("send_prompt is refused");

    assert!(matches!(error, DraftError::Session { .. }), "{error}");
    let text = error.to_string();
    assert!(text.contains("could not send the prompt"), "{text}");
    assert!(text.contains("refuses the prompt"), "{text}");
    let records = fake.records();
    let labels = label(&records);
    assert!(
        labels.contains(&"harness:interrupt".to_owned()),
        "the created session is interrupted: {labels:?}"
    );
    assert_eq!(
        records
            .iter()
            .filter(|record| record.cmd == "unsubscribe")
            .count(),
        2
    );
    wait_closed(&fake);
}

#[test]
fn an_unrelenting_overflow_storm_resubscribes_then_fails_and_interrupts() {
    let scratch = Scratch::new("overflow");
    let mut request = draft_request(&scratch);
    request.timeouts = DoorTimeouts {
        session: Duration::from_millis(500),
        idle: Duration::from_secs(5),
        turn: Duration::from_secs(5),
    };
    let fake = FakeDoor::start(Mode::Overflow, None);
    let started = Instant::now();
    let error = author::draft(&request, connect(&fake), &DraftCancel::new())
        .expect_err("an unrelenting overflow storm fails");
    let text = error.to_string();
    assert!(matches!(error, DraftError::Session { .. }), "{text}");
    assert!(text.contains("subscribe-overflow"), "{text}");
    assert!(
        started.elapsed() < Duration::from_secs(2),
        "the overflow storm fails before the long caps"
    );
    let records = fake.records();
    assert!(
        records
            .iter()
            .any(|record| record.label() == "harness:interrupt")
    );
    let session_subscribes: Vec<&Recorded> = records
        .iter()
        .filter(|record| {
            record.cmd == "subscribe"
                && record.frame.get("session").and_then(Value::as_str) == Some(SESSION)
        })
        .collect();
    assert!(
        session_subscribes.len() > 1,
        "the client resubscribed before failing: {:?}",
        label(&records)
    );
    let first_id = session_subscribes[0].subscription();
    assert!(
        session_subscribes
            .iter()
            .all(|record| record.subscription() == first_id),
        "every resubscribe reuses the same subscription id"
    );
    wait_closed(&fake);
}

#[test]
fn an_overflow_that_skips_idle_reconciles_and_finishes_the_draft() {
    let scratch = Scratch::new("overflow-skips-idle");
    let mut request = draft_request(&scratch);
    request.timeouts = DoorTimeouts {
        session: Duration::from_secs(2),
        idle: Duration::from_secs(5),
        turn: Duration::from_secs(10),
    };
    let fake = FakeDoor::start(
        Mode::OverflowSkipsIdle,
        Some((
            author::draft_artifact_path(&request.workspace),
            flow_toml("authored", 1),
        )),
    );
    let started = Instant::now();
    let draft = author::draft(&request, connect(&fake), &DraftCancel::new())
        .expect("the skipped idle is reconciled");
    assert_eq!(draft.workflow.name, "authored");
    assert!(
        draft.cleanup_warnings.is_empty(),
        "{:?}",
        draft.cleanup_warnings
    );
    assert!(
        started.elapsed() < Duration::from_secs(2),
        "reconciliation did not wait for the silence cap"
    );
    let records = fake.records();
    assert!(
        records
            .iter()
            .any(|record| record.label() == "harness:session"),
        "the runtime session status was probed after overflow: {:?}",
        label(&records)
    );
    assert!(
        !records
            .iter()
            .any(|record| record.label() == "harness:interrupt"),
        "a completed session is not interrupted"
    );
    assert_no_forbidden_requests(&records);
    wait_closed(&fake);
}

#[test]
fn an_overflow_while_still_running_keeps_waiting_for_idle() {
    let scratch = Scratch::new("overflow-running");
    let mut request = draft_request(&scratch);
    request.timeouts = DoorTimeouts {
        session: Duration::from_secs(2),
        idle: Duration::from_secs(2),
        turn: Duration::from_secs(5),
    };
    let fake = FakeDoor::start(
        Mode::OverflowThenIdlePush,
        Some((
            author::draft_artifact_path(&request.workspace),
            flow_toml("authored", 1),
        )),
    );
    let draft = author::draft(&request, connect(&fake), &DraftCancel::new())
        .expect("the later idle push still finishes the draft");
    assert_eq!(draft.workflow.name, "authored");
    let labels = label(&fake.records());
    assert!(labels.contains(&"harness:session".to_owned()), "{labels:?}");
    assert!(
        !labels.contains(&"harness:interrupt".to_owned()),
        "{labels:?}"
    );
    wait_closed(&fake);
}

#[test]
fn an_overflow_that_drops_the_whole_turn_uses_transcript_proof() {
    let scratch = Scratch::new("overflow-transcript");
    let request = draft_request(&scratch);
    let fake = FakeDoor::start(
        Mode::OverflowCompletedBeforeProbe,
        Some((
            author::draft_artifact_path(&request.workspace),
            flow_toml("authored", 1),
        )),
    );
    let draft = author::draft(&request, connect(&fake), &DraftCancel::new())
        .expect("transcript terminal proof completes the turn");
    assert_eq!(draft.workflow.name, "authored");
    let labels = label(&fake.records());
    assert!(
        labels.contains(&"harness:transcript".to_owned()),
        "{labels:?}"
    );
    assert!(
        !labels.contains(&"harness:interrupt".to_owned()),
        "{labels:?}"
    );
    wait_closed(&fake);
}

#[test]
fn an_overflow_losing_the_create_push_finds_the_session_by_title() {
    let scratch = Scratch::new("overflow-create");
    let request = draft_request(&scratch);
    let fake = FakeDoor::start(
        Mode::OverflowCreatePushLost,
        Some((
            author::draft_artifact_path(&request.workspace),
            flow_toml("authored", 1),
        )),
    );
    let draft = author::draft(&request, connect(&fake), &DraftCancel::new())
        .expect("the session id is found from harness sessions after overflow");
    assert_eq!(draft.session, SESSION);
    let records = fake.records();
    let labels = label(&records);
    assert!(
        labels.contains(&"harness:sessions".to_owned()),
        "{labels:?}"
    );
    let broad_subscribes: Vec<&Recorded> = records
        .iter()
        .filter(|record| record.cmd == "subscribe" && record.frame.get("session").is_none())
        .collect();
    assert_eq!(
        broad_subscribes.len(),
        2,
        "broad subscription resubscribed once"
    );
    assert_eq!(
        broad_subscribes[0].subscription(),
        broad_subscribes[1].subscription(),
        "resubscribe kept the broad subscription id"
    );
    wait_closed(&fake);
}

#[test]
fn opencode_v1_teardown_stops_the_workspace_server_on_success_and_failure() {
    // Success: the draft finishes clean, the workspace-scoped server is stopped
    // so its cwd no longer locks the temporary checkout, and no warning remains.
    let scratch = Scratch::new("v1-stop-success");
    let request = opencode_v1_request(&scratch);
    let fake = FakeDoor::start_for(
        Mode::Success,
        Some((
            author::draft_artifact_path(&request.workspace),
            flow_toml_v1("authored", 1),
        )),
        HARNESS_V1,
    );
    let draft =
        author::draft(&request, connect(&fake), &DraftCancel::new()).expect("v1 draft is accepted");
    assert_eq!(draft.workflow.name, "authored");
    assert!(
        draft.cleanup_warnings.is_empty(),
        "{:?}",
        draft.cleanup_warnings
    );
    let labels = label(&fake.records());
    assert_eq!(
        labels,
        vec![
            "harness:start",
            "subscribe",
            "harness:create",
            "unsubscribe",
            "subscribe",
            "harness:send_prompt",
            "harness:stop",
            "unsubscribe",
        ],
        "stop runs after the turn and before unsubscribe, with no interrupt"
    );
    let records = fake.records();
    let stop = &records[6];
    assert_eq!(
        stop.params().get("harness"),
        Some(&json!(HARNESS_V1)),
        "the v1 workspace server is addressed"
    );
    assert_eq!(
        stop.params().get("directory"),
        Some(&json!(request.workspace.to_string_lossy())),
        "stop is scoped to the private draft workspace"
    );
    assert_no_forbidden_requests(&records);
    wait_closed(&fake);

    // Failure: interrupt still runs and `stop` follows it to release handles.
    let scratch = Scratch::new("v1-stop-failure");
    let request = opencode_v1_request(&scratch);
    let fake = FakeDoor::start_for(Mode::ErrorStatus, None, HARNESS_V1);
    let error = author::draft(&request, connect(&fake), &DraftCancel::new())
        .expect_err("v1 error status fails the draft");
    assert!(
        error.to_string().contains("the session was interrupted"),
        "{error}"
    );
    let labels = label(&fake.records());
    let interrupt_at = labels
        .iter()
        .position(|label| label == "harness:interrupt")
        .expect("interrupt present");
    let stop_at = labels
        .iter()
        .position(|label| label == "harness:stop")
        .expect("stop present after failure");
    assert!(interrupt_at < stop_at, "{labels:?}");
    wait_closed(&fake);
}

#[test]
fn a_refused_interrupt_is_reported_in_the_timeout_error() {
    let scratch = Scratch::new("interruptrefused");
    let mut request = draft_request(&scratch);
    request.timeouts = DoorTimeouts {
        session: Duration::from_millis(500),
        idle: Duration::from_millis(80),
        turn: Duration::from_secs(2),
    };
    let fake = FakeDoor::start(Mode::InterruptRefused, None);
    let error = author::draft(&request, connect(&fake), &DraftCancel::new())
        .expect_err("the session stalls and interrupt is refused");

    assert!(matches!(error, DraftError::TimedOut { .. }), "{error}");
    let text = error.to_string();
    assert!(text.contains("interrupt failed"), "{text}");
    assert!(text.contains("refuses interrupt"), "{text}");
    wait_closed(&fake);
}

#[test]
fn a_refused_unsubscribe_is_reported_on_timeout_and_on_success() {
    // Timeout: both the interrupt note and the refused unsubscribe are shown.
    let scratch = Scratch::new("unsubtimeout");
    let mut request = draft_request(&scratch);
    request.timeouts = DoorTimeouts {
        session: Duration::from_millis(500),
        idle: Duration::from_millis(80),
        turn: Duration::from_secs(2),
    };
    let fake = FakeDoor::start(Mode::UnsubscribeRefusedSilent, None);
    let error = author::draft(&request, connect(&fake), &DraftCancel::new())
        .expect_err("the session stalls");
    let text = error.to_string();
    assert!(matches!(error, DraftError::TimedOut { .. }), "{text}");
    assert!(text.contains("the session was interrupted"), "{text}");
    assert!(text.contains("unsubscribe failed"), "{text}");
    assert!(text.contains("refuses the session unsubscribe"), "{text}");
    wait_closed(&fake);

    // Success: the valid draft is returned and the teardown failure is kept
    // as a warning instead of being ignored.
    let scratch = Scratch::new("unsubsuccess");
    let request = draft_request(&scratch);
    let fake = FakeDoor::start(
        Mode::UnsubscribeRefused,
        Some((
            author::draft_artifact_path(&request.workspace),
            flow_toml("authored", 1),
        )),
    );
    let draft = author::draft(&request, connect(&fake), &DraftCancel::new())
        .expect("the artifact is valid");
    assert_eq!(draft.workflow.name, "authored");
    assert!(
        draft
            .cleanup_warnings
            .iter()
            .any(|warning| warning.contains("unsubscribe failed")),
        "the teardown failure is not ignored: {:?}",
        draft.cleanup_warnings
    );
    wait_closed(&fake);
}

#[test]
fn author_core_uses_no_forbidden_verb_host_start_or_process_spawn() {
    let source = fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("src/author.rs"))
        .expect("read author.rs");
    // Drop line comments and doc comments, as the door's source scan does.
    let code = source
        .lines()
        .filter(|line| {
            let trimmed = line.trim_start();
            !trimmed.starts_with("//") && !trimmed.starts_with('*')
        })
        .collect::<Vec<_>>()
        .join("\n");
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
            "author.rs must not use `{forbidden}`; the draft session is an external \
             harness session over the existing door"
        );
    }
    assert!(
        !code.contains("ensure_started"),
        "authoring core never starts the runtime; the host's explicit Generate path does"
    );
    assert!(
        !code.contains("DoorClient::local") && !code.contains("DoorClient::connect"),
        "the session wrapper takes an already-connected client"
    );
    assert!(
        !code.contains("Command::new") && !code.contains("process::Command"),
        "the authoring core spawns no process"
    );
}
