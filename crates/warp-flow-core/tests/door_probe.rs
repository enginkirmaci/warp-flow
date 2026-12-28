//! Probe: the door client and the [`Harness`] over it against an in-process
//! fake door.
//!
//! The fake speaks the frames measured in
//! `.scratch/warp-flow/spike/FINDINGS.md`: auth, `ping`, `harness metadata`,
//! `models`, `harness start`, `subscribe`, `harness create` (which pushes
//! `session-changed` before its answer, exactly as the real door does),
//! `send_prompt` (which pushes `busy`, the user message and part, the
//! assistant message and part, and `idle` — twice, because the backend
//! duplicates status broadcasts), `harness interrupt`, and
//! `harness transcript`. Every frame the client sends is recorded, so the
//! probe can assert the order and the exact params.
//!
//! There is no network: the listener is on `127.0.0.1:0`, the port is read
//! from its own address, and the server thread dies with the fake.

use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::net::{Shutdown, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde_json::{Value, json};
#[cfg(unix)]
use warp_flow_core::door::read_catalog_in;
use warp_flow_core::door::{DoorClient, DoorHarness, DoorHarnessFactory, DoorTimeouts};
#[cfg(unix)]
use warp_flow_core::graph::Workflow;
use warp_flow_core::graph::{Step, StepKind};
use warp_flow_core::harness::{Harness, StepOutcome, StepRequest};
use warp_flow_core::{Document, Error, RunStatus, Runner, RunnerConfig};

const TOKEN: &str = "probe-token";
const SESSION: &str = "session-fef8a56b-968c-4b7d-a624-169c0d322ee9";
const HARNESS: &str = "dsh";
const MODEL: &str = "opencode-go/deepseek-v4.1-flash";
const PROMPT: &str = "Reply with exactly the word ok and nothing else.";

/// How long a streaming turn keeps moving, and how often a snapshot lands.
///
/// The total (`STREAM_FRAMES * STREAM_INTERVAL`) is deliberately longer than
/// the idle cap the probe hands the client, so a client that measures the
/// whole turn rather than the silence gives up on a session that is working.
const STREAM_FRAMES: u32 = 20;
const STREAM_INTERVAL: Duration = Duration::from_millis(50);

/// How the fake door ends a prompt.
#[derive(Debug, Clone, Copy)]
enum Mode {
    /// Answer with `ok` and finish with `idle` (and duplicate statuses).
    RoundTrip,
    /// Push everything but never `idle`, so the client's cap expires.
    NeverIdle,
    /// Keep streaming part snapshots for longer than the cap, then `idle`:
    /// a working session, not a stuck one.
    Streaming,
    /// Close the connection right after the protocol-4 ping answer.
    CloseAfterAuth,
    /// Push a title-less frame for the new session before its titled push.
    TitlelessFirst,
    /// Push an `idle` status at create, then the normal prompt turn: the stale
    /// idle must be drained so the prompt's own answer still finishes the step.
    IdleAtCreate,
    /// Push an `idle` status at create and never push the prompt's own idle:
    /// a client that accepts the stale status finishes without waiting.
    StaleIdleOnly,
    /// Refuse `send_prompt`, so the session exists and the next step is an
    /// error the client must interrupt, record and unsubscribe.
    PromptError,
    /// Complete the prompt turn but refuse the transcript request.
    TranscriptError,
    /// Push a session-status `error` instead of an idle: the session failed
    /// and must be interrupted before the retry starts.
    StatusError,
    /// Complete the prompt turn's stream with `subscribe-overflow` instead of
    /// an idle status.
    SubscribeOverflow,
    /// Close the connection when the prompt is sent, after the session exists.
    CloseOnPrompt,
    /// Publish dsh enabled but stopped until `harness start`, then ready.
    DshStopped,
    /// Publish dsh enabled but stopped even after `harness start` answers ok.
    DshStillStopped,
    /// Refuse `mcp_set` when it asks to disable MCP.
    McpOffRefused,
}

/// How the fake door identifies itself on `ping`.
#[derive(Debug, Clone, Copy)]
enum FakeIdentity {
    /// A valid protocol-4 `warp-agent` door.
    Protocol4,
    /// An old protocol-3 GUI door.
    Protocol3,
    /// A protocol-4 listener that is not `warp-agent`.
    ForeignApp,
    /// A listener that answers `ping` without naming a version.
    MissingVersion,
    /// A protocol-4 answer that omits the `app` field.
    MissingApp,
    /// An authenticated listener that refuses the protocol ping.
    PingRefused,
}

/// One token rotation the fake door performs during an ensure start.
#[derive(Clone)]
struct FakeRotation {
    second_token: String,
    token_file: PathBuf,
    connections: Arc<AtomicUsize>,
}

/// One request the fake received, in order.
#[derive(Debug, Clone)]
struct Recorded {
    cmd: String,
    method: Option<String>,
    frame: Value,
}

impl Recorded {
    fn params(&self) -> &Value {
        static NULL: Value = Value::Null;
        self.frame.get("params").unwrap_or(&NULL)
    }
}

/// In-process NDJSON door on a kernel-assigned loopback port.
struct FakeDoor {
    port: u16,
    records: Arc<Mutex<Vec<Recorded>>>,
    duplicates: Arc<AtomicUsize>,
    stop: Arc<AtomicBool>,
    handle: Option<JoinHandle<()>>,
}

impl FakeDoor {
    fn start(mode: Mode) -> Self {
        Self::start_with_identity(mode, FakeIdentity::Protocol4)
    }

    fn start_with_identity(mode: Mode, identity: FakeIdentity) -> Self {
        Self::start_configured(mode, identity, None)
    }

    /// A door whose first probe authenticates, its second (the client's
    /// connect) is refused and publishes `second_token`, and later connections
    /// authenticate with that rotated token.
    #[cfg(unix)]
    fn start_rotating(mode: Mode, second_token: &str, token_file: PathBuf) -> Self {
        Self::start_configured(
            mode,
            FakeIdentity::Protocol4,
            Some(FakeRotation {
                second_token: second_token.to_owned(),
                token_file,
                connections: Arc::new(AtomicUsize::new(0)),
            }),
        )
    }

    fn start_configured(
        mode: Mode,
        identity: FakeIdentity,
        rotation: Option<FakeRotation>,
    ) -> Self {
        let listener = TcpListener::bind(("127.0.0.1", 0)).expect("bind the fake door");
        let port = listener
            .local_addr()
            .expect("the fake door has an address")
            .port();
        listener.set_nonblocking(true).expect("a pollable listener");
        let records = Arc::new(Mutex::new(Vec::new()));
        let duplicates = Arc::new(AtomicUsize::new(0));
        let stop = Arc::new(AtomicBool::new(false));

        let thread_records = Arc::clone(&records);
        let thread_duplicates = Arc::clone(&duplicates);
        let thread_stop = Arc::clone(&stop);
        let thread_rotation = rotation.clone();
        let handle = thread::Builder::new()
            .name("fake-door".to_owned())
            .spawn(move || {
                while !thread_stop.load(Ordering::SeqCst) {
                    match listener.accept() {
                        Ok((stream, _)) => {
                            if stream.set_nonblocking(false).is_ok() {
                                let records = Arc::clone(&thread_records);
                                let duplicates = Arc::clone(&thread_duplicates);
                                let rotation = thread_rotation.clone();
                                thread::spawn(move || {
                                    serve(stream, &records, &duplicates, mode, identity, rotation);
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
            duplicates,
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

    fn duplicates(&self) -> usize {
        self.duplicates.load(Ordering::SeqCst)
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
    duplicates: &Arc<AtomicUsize>,
    mode: Mode,
    identity: FakeIdentity,
    rotation: Option<FakeRotation>,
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
    let connection = rotation
        .as_ref()
        .map(|rotation| rotation.connections.fetch_add(1, Ordering::SeqCst));
    if let (Some(rotation), Some(1)) = (&rotation, connection) {
        // The ensure probe authenticated with the first token; the client's
        // connect races a rotation and is refused with the fresh token
        // published.
        if let Some(parent) = rotation.token_file.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let _ = std::fs::write(&rotation.token_file, format!("{}\n", rotation.second_token));
        let _ = send(&mut writer, &json!({"ok": false}));
        return;
    }
    let expected = match (&rotation, connection) {
        (Some(rotation), Some(index)) if index >= 2 => rotation.second_token.as_str(),
        _ => TOKEN,
    };
    let authenticated = provided.as_deref() == Some(expected);
    if send(&mut writer, &json!({"ok": authenticated})).is_err() || !authenticated {
        return;
    }

    let mut subscription: Option<String> = None;
    let mut dsh_ready = !matches!(mode, Mode::DshStopped | Mode::DshStillStopped);
    let mut prompt = String::new();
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
            frame: frame.clone(),
        });

        let result = match (cmd.as_str(), method.as_deref()) {
            ("ping", _) => {
                let answer = match identity {
                    FakeIdentity::Protocol4 => {
                        json!({"id": id, "ok": true, "version": 4, "app": "warp-agent"})
                    }
                    FakeIdentity::Protocol3 => {
                        json!({"id": id, "ok": true, "version": 3, "app": "warp-agent"})
                    }
                    FakeIdentity::ForeignApp => {
                        json!({"id": id, "ok": true, "version": 4, "app": "warp-someone-else"})
                    }
                    FakeIdentity::MissingVersion => {
                        json!({"id": id, "ok": true, "app": "warp-agent"})
                    }
                    FakeIdentity::MissingApp => json!({"id": id, "ok": true, "version": 4}),
                    FakeIdentity::PingRefused => {
                        json!({"id": id, "ok": false, "error": "the probe refuses ping"})
                    }
                };
                let sent = send(&mut writer, &answer);
                if matches!(mode, Mode::CloseAfterAuth) {
                    let _ = writer.shutdown(Shutdown::Both);
                    return;
                }
                sent
            }
            ("harness", Some("metadata")) => send(
                &mut writer,
                &json!({"id": id, "ok": true, "harnesses": harness_metadata(dsh_ready)}),
            ),
            ("models", _) => send(
                &mut writer,
                &json!({
                    "id": id,
                    "ok": true,
                    "models": ["opencode-v2/free-model", MODEL],
                    "catalog": catalog(),
                    "harnesses": [{"id": "opencode-v2", "label": "opencode v2"}, {"id": HARNESS, "label": "DeepSeek (dsh)"}],
                }),
            ),
            ("harness", Some("start")) => {
                if matches!(mode, Mode::DshStopped)
                    && params.get("harness").and_then(Value::as_str) == Some(HARNESS)
                {
                    dsh_ready = true;
                }
                send(&mut writer, &json!({"id": id, "ok": true}))
            }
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
                if subscription.as_deref() == frame.get("subscription").and_then(Value::as_str) {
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
                create(&mut writer, &id, &params, subscription.as_deref(), mode)
            }
            ("harness", Some("send_prompt")) => {
                prompt = params
                    .get("text")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_owned();
                if matches!(mode, Mode::PromptError) {
                    send(
                        &mut writer,
                        &json!({"id": id, "ok": false, "error": "the harness refused the prompt"}),
                    )
                } else if matches!(mode, Mode::CloseOnPrompt) {
                    let _ = writer.shutdown(Shutdown::Both);
                    return;
                } else {
                    let sent = send(&mut writer, &json!({"id": id, "ok": true})).and_then(|()| {
                        pushes(
                            &mut writer,
                            mode,
                            subscription.as_deref(),
                            &prompt,
                            duplicates,
                        )
                    });
                    if sent.is_ok() && matches!(mode, Mode::SubscribeOverflow) {
                        send(
                            &mut writer,
                            &json!({
                                "event": "subscribe-overflow",
                                "error": "event stream lagged; resubscribe",
                            }),
                        )
                    } else {
                        sent
                    }
                }
            }
            ("harness", Some("transcript")) => {
                if matches!(mode, Mode::TranscriptError) {
                    send(
                        &mut writer,
                        &json!({"id": id, "ok": false, "error": "the transcript is unavailable"}),
                    )
                } else {
                    let text = match mode {
                        Mode::NeverIdle | Mode::StaleIdleOnly => "partial",
                        Mode::Streaming => "streamed",
                        _ => "ok",
                    };
                    let answer = if matches!(mode, Mode::NeverIdle) {
                        transcript_answer_with_tool(
                            &id,
                            &prompt,
                            text,
                            "shell",
                            "cargo test --locked image_context_menu",
                        )
                    } else {
                        transcript_answer(&id, &prompt, text)
                    };
                    send(&mut writer, &answer)
                }
            }
            ("harness", Some("interrupt")) => send(&mut writer, &json!({"id": id, "ok": true})),
            ("harness", Some("mcp_set")) => {
                let enabled = params.get("enabled").and_then(Value::as_bool);
                if matches!(mode, Mode::McpOffRefused) && enabled == Some(false) {
                    send(
                        &mut writer,
                        &json!({"id": id, "ok": false, "error": "unsupported: harness operation mcp_servers"}),
                    )
                } else {
                    send(
                        &mut writer,
                        &json!({"id": id, "ok": true, "servers": ["fakeprobe"], "changed": ["fakeprobe"]}),
                    )
                }
            }
            ("open-workspace", _) => send(
                &mut writer,
                &json!({"id": id, "ok": false, "error": "the probe forbids open-workspace"}),
            ),
            _ => send(
                &mut writer,
                &json!({"id": id, "ok": false, "error": format!("unknown command `{cmd}`")}),
            ),
        };
        if result.is_err() {
            return;
        }
    }
}

/// The enabled harness set: `dsh` is managed; `opencode-v2` is attached; the
/// disabled and the unavailable entries must not be selected.
fn harness_metadata(dsh_available: bool) -> Value {
    json!([
        {
            "id": "opencode-v2",
            "label": "opencode v2",
            "connection": "attached",
            "enabled": true,
            "available": true,
            "state": "ready",
        },
        {
            "id": HARNESS,
            "label": "DeepSeek (dsh)",
            "connection": "managed",
            "enabled": true,
            "available": dsh_available,
            "state": if dsh_available { "ready" } else { "stopped" },
        },
        {
            "id": "opencode",
            "label": "opencode",
            "connection": "managed",
            "enabled": false,
            "available": true,
            "state": "stopped",
        },
        {
            "id": "cold",
            "label": "cold managed",
            "connection": "managed",
            "enabled": true,
            "available": false,
            "state": "stopped",
        },
    ])
}

/// The measured catalog shape, one entry per harness.
fn catalog() -> Value {
    json!([
        {
            "key": "opencode-v2/free-model",
            "harness": "opencode-v2",
            "variants": [],
            "context_limit": 100_000,
        },
        {
            "key": MODEL,
            "harness": HARNESS,
            "variants": ["low", "high", "max"],
            "context_limit": 0,
        },
    ])
}

/// `harness create`: the push naming the session arrives before the answer,
/// and the answer's `id` is the request id, never the session id.
fn create(
    stream: &mut TcpStream,
    id: &Value,
    params: &Value,
    subscription: Option<&str>,
    mode: Mode,
) -> std::io::Result<()> {
    let title = params.get("title").cloned().unwrap_or(Value::Null);
    let directory = params.get("directory").cloned().unwrap_or(Value::Null);
    if matches!(mode, Mode::TitlelessFirst) {
        push_event(
            stream,
            "session-status",
            json!({"state": "busy"}),
            subscription.unwrap_or_default(),
        )?;
    }
    push_event(
        stream,
        "session-changed",
        json!({"title": title.clone(), "parent": null, "agent": null}),
        subscription.unwrap_or_default(),
    )?;
    send(
        stream,
        &json!({
            "id": id,
            "ok": true,
            "title": title,
            "parent": null,
            "directory": directory,
            "updated_ms": 1_795_271_546_014_u64,
            "created_ms": 1_795_271_546_014_u64,
        }),
    )?;
    if matches!(mode, Mode::IdleAtCreate | Mode::StaleIdleOnly) {
        // The session broadcasts an initial idle at creation. This lands after
        // the titled push, so a client that does not drain before prompting
        // sees it as the prompt's answer.
        push_event(
            stream,
            "session-status",
            json!({"state": "idle"}),
            subscription.unwrap_or_default(),
        )?;
    }
    Ok(())
}

/// The recorded prompt turn, including the two duplicated status frames.
fn pushes(
    stream: &mut TcpStream,
    mode: Mode,
    subscription: Option<&str>,
    prompt: &str,
    duplicates: &AtomicUsize,
) -> std::io::Result<()> {
    let subscription = subscription.unwrap_or_default();
    push_event(
        stream,
        "session-status",
        json!({"state": "busy"}),
        subscription,
    )?;
    duplicates.fetch_add(1, Ordering::SeqCst);
    push_event(
        stream,
        "session-status",
        json!({"state": "busy"}),
        subscription,
    )?;
    push_event(
        stream,
        "message",
        json!({"id": "msg-user", "role": "user"}),
        subscription,
    )?;
    push_event(
        stream,
        "part",
        json!({
            "id": "msg-user-0",
            "message_id": "msg-user",
            "payload": {"kind": "text", "text": prompt},
        }),
        subscription,
    )?;
    push_event(
        stream,
        "message",
        json!({"id": "dsh-1-1", "role": "assistant"}),
        subscription,
    )?;
    let text = match mode {
        Mode::NeverIdle | Mode::StaleIdleOnly => "partial",
        Mode::Streaming => "streamed",
        _ => "ok",
    };
    push_event(
        stream,
        "part",
        json!({
            "id": "dsh-1-1-t0",
            "message_id": "dsh-1-1",
            "payload": {"kind": "text", "text": text},
        }),
        subscription,
    )?;
    if matches!(mode, Mode::Streaming) {
        // A working session keeps the part snapshot moving. The snapshots are
        // all distinct, so the client cannot dedupe them away, and the turn
        // outlives the cap it is measured against.
        for step in 1..=STREAM_FRAMES {
            thread::sleep(STREAM_INTERVAL);
            push_event(
                stream,
                "part",
                json!({
                    "id": "dsh-1-1-t0",
                    "message_id": "dsh-1-1",
                    "payload": {"kind": "text", "text": format!("{text} {step}")},
                }),
                subscription,
            )?;
        }
    }
    if matches!(
        mode,
        Mode::RoundTrip
            | Mode::TitlelessFirst
            | Mode::IdleAtCreate
            | Mode::TranscriptError
            | Mode::DshStopped
            | Mode::DshStillStopped
    ) {
        push_event(
            stream,
            "session-status",
            json!({"state": "idle"}),
            subscription,
        )?;
        duplicates.fetch_add(1, Ordering::SeqCst);
        push_event(
            stream,
            "session-status",
            json!({"state": "idle"}),
            subscription,
        )?;
    }
    if matches!(mode, Mode::Streaming) {
        push_event(
            stream,
            "session-status",
            json!({"state": "idle"}),
            subscription,
        )?;
    }
    if matches!(mode, Mode::StatusError) {
        push_event(
            stream,
            "session-status",
            json!({"state": "error", "message": "the probe model failed"}),
            subscription,
        )?;
    }
    Ok(())
}

/// The measured transcript: a user message that repeats the prompt, then the
/// assistant message that is the answer.
fn transcript_answer(id: &Value, prompt: &str, assistant: &str) -> Value {
    json!({
        "id": id,
        "ok": true,
        "messages": [
            {
                "message": {
                    "id": "msg-user",
                    "session": SESSION,
                    "role": "user",
                    "created_ms": 1_795_271_546_165_u64,
                    "completed_ms": null,
                    "provider": null,
                    "model": null,
                    "error": null,
                    "tokens": null,
                    "cost_micros": null,
                },
                "parts": [
                    {"id": "msg-user-0", "payload": {"kind": "text", "text": prompt}}
                ],
            },
            {
                "message": {
                    "id": "dsh-1-1",
                    "session": SESSION,
                    "role": "assistant",
                    "created_ms": 1_795_271_546_081_u64,
                    "completed_ms": 1_795_271_550_185_u64,
                    "provider": "opencode-go",
                    "model": "deepseek-v4.1-flash",
                    "error": null,
                    "tokens": {"input": 20070, "output": 3, "reasoning": 0, "cache_read": 0, "cache_write": 0},
                    "cost_micros": 0,
                },
                "parts": [
                    {"id": "dsh-1-1-t0", "payload": {"kind": "text", "text": assistant}}
                ],
            },
        ],
    })
}

/// The same transcript with a still-running tool part in the latest assistant
/// message, as a timed-out shell command leaves it.
fn transcript_answer_with_tool(
    id: &Value,
    prompt: &str,
    assistant: &str,
    tool: &str,
    command: &str,
) -> Value {
    let mut answer = transcript_answer(id, prompt, assistant);
    if let Some(parts) = answer["messages"][1]["parts"].as_array_mut() {
        parts.push(json!({
            "id": "dsh-1-1-tool",
            "payload": {
                "kind": "tool",
                "name": tool,
                "state": {"kind": "running"},
                "input": {"command": command},
                "title": null,
                "metadata": null,
            },
        }));
    }
    answer
}

fn push_event(
    stream: &mut TcpStream,
    kind: &str,
    data: Value,
    subscription: &str,
) -> std::io::Result<()> {
    send(
        stream,
        &json!({
            "event": "harness-event",
            "harness": HARNESS,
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

/// One harness step request for a fixed work directory.
fn step_request(prompt: &str) -> StepRequest {
    let workdir = std::env::temp_dir().join("warp-flow-door-probe");
    StepRequest {
        step: Step {
            id: "code".to_owned(),
            kind: StepKind::Harness,
            skill: Some("code".to_owned()),
            enabled: true,
            harness: None,
            model: None,
            effort: None,
            agent: None,
            disable_mcp: false,
            command: None,
            command_windows: None,
            cwd: None,
            timeout_secs: None,
            depends_on: Some(Vec::new()),
            produces: None,
            edges: Vec::new(),
            per_task: false,
            ask: None,
            options: None,
            mode: None,
            push: false,
            on_conflict: None,
            on_gate_failed: None,
        },
        issue: workdir.join("issue"),
        workdir,
        prompt: prompt.to_owned(),
        task: None,
        attempt: 1,
        session: Arc::new(Mutex::new(None)),
        progress: Arc::new(Mutex::new(
            warp_flow_core::harness::SessionProgress::default(),
        )),
    }
}

#[test]
fn a_round_trip_returns_the_assistant_text_only() {
    let fake = FakeDoor::start(Mode::RoundTrip);
    let mut harness = DoorHarness::connect(fake.port(), TOKEN).expect("connect to the fake door");

    let request = step_request(PROMPT);
    let outcome = harness
        .run(&request)
        .expect("the fake door completes the step");

    match outcome {
        StepOutcome::Done { wrote, text } => {
            assert!(
                wrote.is_empty(),
                "the harness writes no issue-folder file; the scheduler does: {wrote:?}"
            );
            let record = request
                .session
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .take()
                .expect("the door leaves its session record on the request");
            assert!(!record.harness.is_empty(), "the harness is recorded");
            assert!(!record.session.is_empty(), "the session id is recorded");
            assert_eq!(record.status, "done");
            assert_eq!(record.text, "ok");
            assert_eq!(text, "ok", "the transcript's assistant text is the answer");
            assert_ne!(text, PROMPT, "the echoed prompt must not be returned");
        }
        other => panic!("expected Done, got {other:?}"),
    }
}

#[test]
fn a_titleless_frame_before_the_titled_one_does_not_lose_the_session() {
    let fake = FakeDoor::start(Mode::TitlelessFirst);
    let mut harness = DoorHarness::connect(fake.port(), TOKEN).expect("connect to the fake door");

    let outcome = harness
        .run(&step_request(PROMPT))
        .expect("the titled push still names the session");
    assert!(
        matches!(outcome, StepOutcome::Done { ref text, .. } if text == "ok"),
        "a title-less event for the new session must not hide its titled push: {outcome:?}"
    );
}

#[test]
fn duplicate_status_frames_do_not_break_the_idle_wait() {
    let fake = FakeDoor::start(Mode::RoundTrip);
    let mut harness = DoorHarness::connect(fake.port(), TOKEN).expect("connect to the fake door");

    let outcome = harness
        .run(&step_request(PROMPT))
        .expect("duplicates must not disturb the wait");

    assert!(
        matches!(outcome, StepOutcome::Done { .. }),
        "expected Done, got {outcome:?}"
    );
    assert!(
        fake.duplicates() >= 2,
        "the probe must have sent duplicate busy and idle frames, sent {}",
        fake.duplicates()
    );
}

#[test]
fn the_harness_subscribes_before_create_and_narrows_afterwards() {
    let fake = FakeDoor::start(Mode::RoundTrip);
    let mut harness = DoorHarness::connect(fake.port(), TOKEN).expect("connect to the fake door");
    let request = step_request(PROMPT);
    harness
        .run(&request)
        .expect("the fake door completes the step");
    let records = fake.records();

    let start = records
        .iter()
        .position(|record| record.cmd == "harness" && record.method.as_deref() == Some("start"))
        .expect("harness start was sent");
    let broad = records
        .iter()
        .position(|record| record.cmd == "subscribe" && record.frame.get("session").is_none())
        .expect("a harness-only subscribe was sent");
    let create = records
        .iter()
        .position(|record| record.cmd == "harness" && record.method.as_deref() == Some("create"))
        .expect("harness create was sent");
    let narrow = records
        .iter()
        .position(|record| record.cmd == "subscribe" && record.frame.get("session").is_some())
        .expect("the subscription was narrowed to the session");

    assert!(
        start < broad,
        "`harness start` must attach the pump before subscribing: {records:#?}"
    );
    assert!(
        broad < create,
        "the session id only exists in a push, so subscribe before create: {records:#?}"
    );
    assert!(
        create < narrow,
        "the narrowed subscription needs the id the push named: {records:#?}"
    );

    let created = &records[create];
    assert_eq!(created.params()["harness"], json!(HARNESS));
    assert_eq!(
        created.params()["model"],
        json!(MODEL),
        "the managed dsh harness's first catalog model is used"
    );
    assert_eq!(
        created.params()["directory"],
        json!(request.workdir.to_string_lossy().into_owned())
    );
    let prompt = records
        .iter()
        .position(|record| {
            record.cmd == "harness" && record.method.as_deref() == Some("send_prompt")
        })
        .expect("harness send_prompt was sent");
    assert_eq!(records[prompt].params()["text"], json!(PROMPT));
    assert_eq!(records[prompt].params()["model"], json!(MODEL));
    assert_eq!(records[prompt].params()["session"], json!(SESSION));
    assert_eq!(
        records[narrow].frame["session"],
        json!(SESSION),
        "the narrowed subscription targets the pushed session"
    );

    assert!(
        !records.iter().any(|record| record.cmd == "open-workspace"),
        "the door route must not create a visible workspace row"
    );
    assert!(
        !records.iter().any(|record| {
            record.cmd == "run-prompt" || record.method.as_deref() == Some("run-prompt")
        }),
        "the door route must not use run-prompt"
    );
}

#[test]
fn a_session_that_keeps_streaming_past_the_cap_finishes() {
    let fake = FakeDoor::start(Mode::Streaming);
    let client = DoorClient::connect(fake.port(), TOKEN).expect("connect to the fake door");
    // The turn outlives the silence window several times over while every
    // single gap inside it stays far below it.
    let timeouts = DoorTimeouts {
        session: Duration::from_secs(2),
        idle: Duration::from_millis(400),
        turn: Duration::from_secs(30),
    };
    let mut harness = DoorHarness::with_timeouts(client, timeouts);

    let outcome = harness
        .run(&step_request(PROMPT))
        .expect("a working session is not an engine error");

    match outcome {
        StepOutcome::Done { text, .. } => assert_eq!(
            text, "streamed",
            "the streamed turn finished and its transcript is the answer"
        ),
        StepOutcome::Blocked { reason } => {
            panic!("a session that kept pushing part snapshots was treated as stuck: {reason}")
        }
    }

    let records = fake.records();
    assert!(
        records
            .iter()
            .all(|record| record.method.as_deref() != Some("interrupt")),
        "a working session must not be interrupted: {records:#?}"
    );
}

#[test]
fn a_named_stopped_harness_is_started_before_the_catalog_refuses_it() {
    let fake = FakeDoor::start(Mode::DshStopped);
    let mut harness = DoorHarness::connect(fake.port(), TOKEN).expect("connect to the fake door");
    let mut request = step_request(PROMPT);
    request.step.harness = Some(HARNESS.to_owned());
    request.step.model = Some(MODEL.to_owned());
    request.step.effort = Some("max".to_owned());

    let outcome = harness
        .run(&request)
        .expect("the named harness starts and the step completes");
    assert!(
        matches!(outcome, StepOutcome::Done { ref text, .. } if text == "ok"),
        "expected Done, got {outcome:?}"
    );
    let records = fake.records();
    let metadata: Vec<usize> = records
        .iter()
        .enumerate()
        .filter(|(_, record)| {
            record.cmd == "harness" && record.method.as_deref() == Some("metadata")
        })
        .map(|(index, _)| index)
        .collect();
    let start = records
        .iter()
        .position(|record| record.cmd == "harness" && record.method.as_deref() == Some("start"))
        .expect("the stopped named harness was started");
    let create = records
        .iter()
        .position(|record| record.cmd == "harness" && record.method.as_deref() == Some("create"))
        .expect("the session was created");
    assert_eq!(metadata.len(), 2, "the catalog is re-read after starting");
    assert!(
        metadata[0] < start && start < metadata[1],
        "the start sits between the two catalog reads: {records:#?}"
    );
    assert_eq!(records[start].params()["harness"], json!(HARNESS));
    assert_eq!(
        records[start].params()["directory"],
        json!(request.workdir.to_string_lossy().into_owned())
    );
    assert!(metadata[1] < create, "the create follows the ready catalog");
    assert_eq!(records[create].params()["model"], json!(MODEL));
    let prompt = records
        .iter()
        .position(|record| {
            record.cmd == "harness" && record.method.as_deref() == Some("send_prompt")
        })
        .expect("the prompt was sent");
    assert_eq!(
        records[prompt].params()["variant"],
        json!("max"),
        "the declared effort survives the start-then-choose path"
    );
}

#[test]
fn a_named_harness_that_stays_unavailable_is_refused() {
    let fake = FakeDoor::start(Mode::DshStillStopped);
    let mut harness = DoorHarness::connect(fake.port(), TOKEN).expect("connect to the fake door");
    let mut request = step_request(PROMPT);
    request.step.harness = Some(HARNESS.to_owned());

    let error = harness
        .run(&request)
        .expect_err("a harness still stopped after start blocks the step");
    let text = error.to_string();
    assert!(
        text.contains("step `code`") && text.contains("`dsh`") && text.contains("unavailable"),
        "the refusal names the step and the harness: {text}"
    );
    let records = fake.records();
    let start = records
        .iter()
        .position(|record| record.cmd == "harness" && record.method.as_deref() == Some("start"))
        .expect("starting the named harness was attempted");
    let metadata_after = records
        .iter()
        .enumerate()
        .skip(start + 1)
        .find(|(_, record)| record.cmd == "harness" && record.method.as_deref() == Some("metadata"))
        .map(|(index, _)| index)
        .expect("the catalog is re-read after the start");
    assert!(start < metadata_after);
    assert!(
        !records
            .iter()
            .any(|record| record.cmd == "harness" && record.method.as_deref() == Some("create")),
        "no session is created for an unavailable harness: {records:#?}"
    );
}

#[test]
fn an_unknown_named_harness_is_refused_without_starting_anything() {
    let fake = FakeDoor::start(Mode::DshStopped);
    let mut harness = DoorHarness::connect(fake.port(), TOKEN).expect("connect to the fake door");
    let mut request = step_request(PROMPT);
    request.step.harness = Some("nowhere".to_owned());

    let error = harness
        .run(&request)
        .expect_err("a harness the door does not publish is refused");
    let text = error.to_string();
    assert!(
        text.contains("does not publish") && text.contains("`nowhere`"),
        "the refusal names the unknown harness: {text}"
    );
    assert!(
        !fake
            .records()
            .iter()
            .any(|record| record.cmd == "harness" && record.method.as_deref() == Some("start")),
        "an unknown name is not sent to start"
    );
}

#[test]
fn a_session_that_never_idles_is_interrupted_and_reported_blocked() {
    let fake = FakeDoor::start(Mode::NeverIdle);
    let client = DoorClient::connect(fake.port(), TOKEN).expect("connect to the fake door");
    let timeouts = DoorTimeouts {
        session: Duration::from_secs(2),
        idle: Duration::from_millis(250),
        turn: Duration::from_secs(30),
    };
    let mut harness = DoorHarness::with_timeouts(client, timeouts);

    let outcome = harness
        .run(&step_request(PROMPT))
        .expect("an idle timeout is a blocked step, not an engine error");

    match outcome {
        StepOutcome::Blocked { reason } => {
            assert!(
                reason.contains("no progress"),
                "the reason names the silence that expired, not a total cap: {reason}"
            );
            assert!(
                reason.contains("250"),
                "the reason names the cap that expired: {reason}"
            );
            assert!(
                reason.contains("partial transcript"),
                "the partial text is quoted: {reason}"
            );
            assert!(
                reason.contains("last running tool"),
                "the repair names the tool that was still running: {reason}"
            );
            assert!(
                reason.contains("`shell` `cargo test --locked image_context_menu`"),
                "the repair names the hung command: {reason}"
            );
        }
        other => panic!("expected Blocked, got {other:?}"),
    }

    let records = fake.records();
    let interrupt = records
        .iter()
        .rposition(|record| {
            record.cmd == "harness" && record.method.as_deref() == Some("interrupt")
        })
        .expect("the still-busy session was interrupted");
    let transcript = records
        .iter()
        .rposition(|record| {
            record.cmd == "harness" && record.method.as_deref() == Some("transcript")
        })
        .expect("the partial transcript was fetched");
    assert!(
        interrupt < transcript,
        "interrupt before the partial transcript: {records:#?}"
    );
    assert_eq!(
        records[interrupt].params()["session"],
        json!(SESSION),
        "the interrupt names the session"
    );
}

#[test]
fn a_connection_that_dies_is_an_error_not_a_panic() {
    let fake = FakeDoor::start(Mode::CloseAfterAuth);
    let mut harness =
        DoorHarness::connect(fake.port(), TOKEN).expect("the welcome is read before the hang-up");

    let outcome = harness.run(&step_request(PROMPT));

    match outcome {
        Err(Error::DoorUnavailable(reason)) => assert!(
            reason.contains("door"),
            "a pre-session closed door is typed unavailable: {reason}"
        ),
        other => panic!("a closed door is a typed error the caller can report: {other:?}"),
    }
}

const HARNESS_WORKFLOW: &str = r#"
schema = 3
name = "implement"
revision = 1

[[step]]
id = "code"
kind = "harness"
skill = "code"
"#;

/// A temp directory that removes itself.
struct Scratch {
    path: PathBuf,
}

impl Scratch {
    fn new() -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        let path = std::env::temp_dir().join(format!(
            "warp-flow-door-probe-{}-{nanos}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        fs::create_dir_all(&path).expect("scratch directory");
        Self { path }
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

/// A fresh issue folder for a runner test.
fn issue_dir(scratch: &Scratch) -> PathBuf {
    let issue = scratch.path.join("issue");
    fs::create_dir_all(issue.join("issues")).expect("issue folder");
    issue
}

#[cfg(unix)]
const TWO_HARNESS_WORKFLOW: &str = r#"
schema = 3
name = "implement"
revision = 1
# This fake door reports one harness in every push, so the review step keeps
# the harness the step declares instead of the flow-only reviewer profile.
reviewer_read_only = false

[[step]]
id = "code"
kind = "harness"
skill = "code"

[[step]]
id = "review"
kind = "harness"
skill = "review"
"#;

#[cfg(unix)]
const GATE_WORKFLOW: &str = r#"
schema = 3
name = "implement"
revision = 1

[[step]]
id = "check"
kind = "gate"
command = "true"
cwd = "."
timeout_secs = 30
"#;

/// Write the endpoint files a door publishes, without starting a CLI.
#[cfg(unix)]
fn publish_endpoint(agent_dir: &Path, port: u16, token: &str) {
    fs::create_dir_all(agent_dir).expect("agent directory");
    fs::write(agent_dir.join("ipc.token"), format!("{token}\n")).expect("token file");
    fs::write(agent_dir.join("ipc.port"), format!("{port}\n")).expect("port file");
}

#[cfg(unix)]
fn runner_with_workflow(
    workflow_text: &str,
    issue: &Path,
    factory: DoorHarnessFactory,
) -> Runner<DoorHarness> {
    let workflow = Workflow::parse(workflow_text).expect("workflow parses");
    workflow.validate().expect("workflow validates");
    let mut config: RunnerConfig<DoorHarness> =
        RunnerConfig::with_factory(issue, workflow, factory);
    config.max_attempts = 1;
    config.log = Box::new(warp_flow_core::MemoryLog::new());
    Runner::with_factory(config).expect("runner")
}

#[cfg(unix)]
fn sh_quote(path: &Path) -> String {
    format!("'{}'", path.display().to_string().replace('\'', "'\\''"))
}

#[cfg(unix)]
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

/// A scratch home with a registered fake GUI, a companion CLI slot and the
/// endpoint directory the kit helper resolves.
#[cfg(unix)]
struct HomeInstall {
    agent_dir: PathBuf,
    registry: PathBuf,
    companion: PathBuf,
    gui_marker: PathBuf,
    spawn_marker: PathBuf,
}

#[cfg(unix)]
impl HomeInstall {
    fn new(scratch: &Scratch, with_companion: bool) -> Self {
        let home = scratch.path.join("home");
        let agent_dir = home.join(".warp").join("agent");
        let bin = home.join("bin");
        fs::create_dir_all(&bin).expect("bin directory");
        let gui_marker = bin.join("gui-launched");
        let spawn_marker = bin.join("cli-spawned");
        let gui = bin.join(warpui_kit_platform::sibling::exe_name("warp-agent"));
        write_executable(
            &gui,
            &format!(
                "#!/bin/sh\nprintf 'gui\\n' >> {}\nexit 0\n",
                sh_quote(&gui_marker)
            ),
        );
        let companion = bin.join(warpui_kit_platform::sibling::exe_name("warp-agent-cli"));
        let registry = home.join(".warp").join("apps.json");
        fs::create_dir_all(registry.parent().expect("registry parent"))
            .expect("registry parent directory");
        let mut apps = warpui_kit_platform::registry::AppsFile::default();
        apps.set("warp-agent", &gui);
        warpui_kit_platform::registry::write_at(&registry, &apps).expect("registry");
        let install = Self {
            agent_dir,
            registry,
            companion,
            gui_marker,
            spawn_marker,
        };
        if with_companion {
            install.set_companion("#!/bin/sh\nexit 0\n");
        }
        install
    }

    /// Replace the companion executable with a complete script.
    fn set_companion(&self, script: &str) {
        write_executable(&self.companion, script);
    }

    /// A companion that records its `serve` invocation and publishes `port`
    /// and `token`, as the real headless host would.
    fn publish_on_serve(&self, port: u16, token: &str) -> String {
        format!(
            "#!/bin/sh\n\
             [ \"$1\" = serve ] || {{ printf 'bad-args:%s\\n' \"$*\" >> {marker}; exit 9; }}\n\
             printf 'spawned\\n' >> {marker}\n\
             mkdir -p {agent_dir}\n\
             printf '%s\\n' '{token}' > {token_file}\n\
             printf '%s\\n' '{port}' > {port_file}\n\
             exit 0\n",
            marker = sh_quote(&self.spawn_marker),
            agent_dir = sh_quote(&self.agent_dir),
            token = token,
            token_file = sh_quote(&self.agent_dir.join("ipc.token")),
            port_file = sh_quote(&self.agent_dir.join("ipc.port")),
        )
    }

    fn spawns(&self) -> usize {
        fs::read_to_string(&self.spawn_marker)
            .map(|text| text.lines().count())
            .unwrap_or(0)
    }

    fn assert_gui_never_launched(&self) {
        assert!(
            !self.gui_marker.exists(),
            "the Flow run dispatch must never launch the GUI"
        );
    }
}

/// A runner over one harness step, its sessions arriving through `fake`.
fn door_runner(fake: &FakeDoor, issue: &Path) -> Runner<DoorHarness> {
    let workflow =
        warp_flow_core::graph::Workflow::parse(HARNESS_WORKFLOW).expect("workflow parses");
    workflow.validate().expect("workflow validates");
    let config: RunnerConfig<DoorHarness> = RunnerConfig::with_factory(
        issue,
        workflow,
        DoorHarnessFactory::connect(fake.port(), TOKEN),
    );
    let mut config = config;
    config.max_attempts = 1;
    config.log = Box::new(warp_flow_core::MemoryLog::new());
    Runner::with_factory(config).expect("runner")
}

fn run_record(issue: &Path) -> Document {
    Document::read(issue.join("run.md")).expect("run.md parses")
}

#[test]
fn a_prompt_error_after_create_interrupts_records_the_session_and_unsubscribes() {
    let scratch = Scratch::new();
    let issue = issue_dir(&scratch);
    let fake = FakeDoor::start(Mode::PromptError);
    let mut runner = door_runner(&fake, &issue);

    assert_eq!(runner.run().expect("run"), RunStatus::Blocked);
    let records = fake.records();
    let interrupt = records
        .iter()
        .find(|record| {
            record.cmd == "harness"
                && record.method.as_deref() == Some("interrupt")
                && record.params()["session"] == json!(SESSION)
        })
        .unwrap_or_else(|| panic!("the failed session was not interrupted: {records:#?}"));
    assert_eq!(interrupt.params()["harness"], json!(HARNESS));

    let narrow = records
        .iter()
        .find(|record| {
            record.cmd == "subscribe"
                && record.frame.get("session").and_then(Value::as_str) == Some(SESSION)
        })
        .expect("the narrowed subscription was made");
    let subscription = narrow
        .frame
        .get("subscription")
        .cloned()
        .expect("the narrow subscription has an id");
    assert!(
        records.iter().any(|record| {
            record.cmd == "unsubscribe" && record.frame.get("subscription") == Some(&subscription)
        }),
        "the session subscription was not dropped: {records:#?}"
    );

    let session = Document::read(issue.join("sessions/code.md"))
        .expect("the failed session was recorded for the scheduler");
    assert_eq!(
        session.front.get("session"),
        Some(SESSION),
        "the record names the harness session"
    );
    assert_eq!(
        session.front.get("status"),
        Some("failed"),
        "the session record is failed, not done"
    );
    assert!(
        session.body.contains("refused the prompt"),
        "the record carries the error text: {}",
        session.body
    );

    let record = run_record(&issue);
    assert_eq!(record.front.get("status"), Some("blocked"));
    assert_eq!(record.front.get("running"), None);
    assert!(
        record.body.contains("| code | - | 1 | blocked |"),
        "{}",
        record.body
    );
    let repair = fs::read_to_string(issue.join("repairs/01.md")).expect("repair written");
    assert!(repair.contains("refused the prompt"), "{repair}");
}

#[test]
fn a_failed_session_status_is_interrupted_before_the_retry() {
    let scratch = Scratch::new();
    let issue = issue_dir(&scratch);
    let fake = FakeDoor::start(Mode::StatusError);
    let mut runner = door_runner(&fake, &issue);

    assert_eq!(runner.run().expect("run"), RunStatus::Blocked);
    let records = fake.records();
    let interrupt = records
        .iter()
        .find(|record| {
            record.cmd == "harness"
                && record.method.as_deref() == Some("interrupt")
                && record.params()["session"] == json!(SESSION)
        })
        .unwrap_or_else(|| panic!("the failed session was not interrupted: {records:#?}"));
    assert_eq!(interrupt.params()["harness"], json!(HARNESS));

    let session = Document::read(issue.join("sessions/code.md"))
        .expect("the failed session was recorded for the scheduler");
    assert_eq!(session.front.get("status"), Some("failed"));

    let record = run_record(&issue);
    assert_eq!(record.front.get("status"), Some("blocked"));
    assert!(
        record.body.contains("| code | - | 1 | blocked |"),
        "{}",
        record.body
    );
    let repair = fs::read_to_string(issue.join("repairs/01.md")).expect("repair written");
    assert!(repair.contains("status `error`"), "{repair}");
    assert!(repair.contains("the probe model failed"), "{repair}");
}

#[test]
fn a_pre_prompt_idle_is_drained_and_the_prompt_answer_still_finishes() {
    let fake = FakeDoor::start(Mode::IdleAtCreate);
    let client = DoorClient::connect(fake.port(), TOKEN).expect("connect to the fake door");
    let timeouts = DoorTimeouts {
        session: Duration::from_secs(2),
        idle: Duration::from_secs(2),
        turn: Duration::from_secs(10),
    };
    let mut harness = DoorHarness::with_timeouts(client, timeouts);

    let outcome = harness
        .run(&step_request(PROMPT))
        .expect("the prompt's own answer finishes the turn");
    assert!(
        matches!(outcome, StepOutcome::Done { ref text, .. } if text == "ok"),
        "the stale create-time idle did not consume the turn: {outcome:?}"
    );
}

#[test]
fn a_pre_prompt_idle_does_not_finish_the_turn_before_its_own_answer() {
    let fake = FakeDoor::start(Mode::StaleIdleOnly);
    let client = DoorClient::connect(fake.port(), TOKEN).expect("connect to the fake door");
    let timeouts = DoorTimeouts {
        session: Duration::from_secs(2),
        idle: Duration::from_millis(250),
        turn: Duration::from_secs(5),
    };
    let mut harness = DoorHarness::with_timeouts(client, timeouts);
    let started = Instant::now();

    let outcome = harness
        .run(&step_request(PROMPT))
        .expect("a silent prompted session is a blocked step");
    let elapsed = started.elapsed();

    match outcome {
        StepOutcome::Blocked { reason } => assert!(
            reason.contains("no progress"),
            "it waited for the prompt's own answer instead of taking the stale idle: {reason}"
        ),
        other => panic!("a create-time idle must not finish the prompted turn: {other:?}"),
    }
    assert!(
        elapsed >= Duration::from_millis(150),
        "the silence budget elapsed before the wait ended: {elapsed:?}"
    );
}

#[test]
fn a_subscribe_overflow_fails_fast_and_names_the_lost_stream() {
    let fake = FakeDoor::start(Mode::SubscribeOverflow);
    let client = DoorClient::connect(fake.port(), TOKEN).expect("connect to the fake door");
    let timeouts = DoorTimeouts {
        session: Duration::from_secs(2),
        idle: Duration::from_secs(5),
        turn: Duration::from_secs(20),
    };
    let mut harness = DoorHarness::with_timeouts(client, timeouts);
    let request = step_request(PROMPT);
    let started = Instant::now();

    let error = match harness.run(&request) {
        Err(error) => error,
        Ok(outcome) => panic!("an overflow is not a completed session: {outcome:?}"),
    };
    let elapsed = started.elapsed();
    assert!(
        elapsed < Duration::from_secs(2),
        "the overflow waited out the silence budget: {elapsed:?}"
    );
    let text = error.to_string();
    assert!(
        text.contains("subscribe-overflow") && text.contains("event stream"),
        "the error names the lost stream: {text}"
    );

    let record = request
        .session
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .take()
        .expect("the failed session was recorded");
    assert_eq!(record.status, "failed");
    assert!(
        fake.records().iter().any(|record| {
            record.cmd == "harness" && record.method.as_deref() == Some("interrupt")
        }),
        "the session was interrupted after the lost stream"
    );
}

#[test]
fn an_overflow_becomes_a_repair_naming_the_lost_stream() {
    let scratch = Scratch::new();
    let issue = issue_dir(&scratch);
    let fake = FakeDoor::start(Mode::SubscribeOverflow);
    let mut runner = door_runner(&fake, &issue);

    assert_eq!(runner.run().expect("run"), RunStatus::Blocked);
    let repair = fs::read_to_string(issue.join("repairs/01.md")).expect("repair written");
    assert!(repair.contains("subscribe-overflow"), "{repair}");
    assert!(repair.contains("event stream"), "{repair}");
    let session = Document::read(issue.join("sessions/code.md")).expect("session record");
    assert_eq!(session.front.get("status"), Some("failed"));
}

#[test]
fn a_transcript_failure_interrupts_records_and_unsubscribes() {
    let fake = FakeDoor::start(Mode::TranscriptError);
    let client = DoorClient::connect(fake.port(), TOKEN).expect("connect to the fake door");
    let timeouts = DoorTimeouts {
        session: Duration::from_secs(2),
        idle: Duration::from_secs(2),
        turn: Duration::from_secs(10),
    };
    let mut harness = DoorHarness::with_timeouts(client, timeouts);
    let request = step_request(PROMPT);

    let error = match harness.run(&request) {
        Err(error) => error,
        Ok(outcome) => panic!("a missing transcript is an error: {outcome:?}"),
    };
    assert!(
        error.to_string().contains("transcript"),
        "the error names the transcript: {error}"
    );
    let record = request
        .session
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .take()
        .expect("the failed session was recorded");
    assert_eq!(record.status, "failed");
    let records = fake.records();
    assert!(
        records.iter().any(|record| {
            record.cmd == "harness" && record.method.as_deref() == Some("interrupt")
        }),
        "the session was interrupted after the transcript failure"
    );
    let narrow = records
        .iter()
        .find(|record| {
            record.cmd == "subscribe"
                && record.frame.get("session").and_then(Value::as_str) == Some(SESSION)
        })
        .expect("the narrowed subscription was made");
    let subscription = narrow
        .frame
        .get("subscription")
        .cloned()
        .expect("the narrow subscription has an id");
    assert!(
        records.iter().any(|record| {
            record.cmd == "unsubscribe" && record.frame.get("subscription") == Some(&subscription)
        }),
        "the session subscription was dropped: {records:#?}"
    );
}

#[test]
fn a_mid_session_connection_close_is_a_failed_attempt_with_a_repair() {
    let scratch = Scratch::new();
    let issue = issue_dir(&scratch);
    let fake = FakeDoor::start(Mode::CloseOnPrompt);
    let mut runner = door_runner(&fake, &issue);

    assert_eq!(
        runner.run().expect("run"),
        RunStatus::Blocked,
        "a mid-session transport loss is a failed attempt, not a wait"
    );
    let record = run_record(&issue);
    assert_eq!(record.front.get("status"), Some("blocked"));
    assert!(
        record.body.contains("| code | - | 1 | blocked |"),
        "{}",
        record.body
    );
    let session = Document::read(issue.join("sessions/code.md")).expect("session record");
    assert_eq!(session.front.get("status"), Some("failed"));
    let repair = fs::read_to_string(issue.join("repairs/01.md")).expect("repair written");
    assert!(
        repair.contains("connection") && repair.contains("closed"),
        "the repair names the transport loss: {repair}"
    );
}

#[test]
fn a_refused_connection_is_a_typed_door_unavailable() {
    let listener = TcpListener::bind(("127.0.0.1", 0)).expect("bind a temporary port");
    let port = listener.local_addr().expect("address").port();
    drop(listener);

    let error = DoorClient::connect(port, TOKEN)
        .err()
        .expect("a refused connection is an error");
    match error {
        Error::DoorUnavailable(reason) => assert!(
            reason.contains("connecting to the door"),
            "the unavailable error names the door: {reason}"
        ),
        other => panic!("a refused connection is typed unavailable: {other:?}"),
    }
}

#[test]
fn a_protocol_4_warp_agent_door_is_accepted_after_a_ping() {
    let fake = FakeDoor::start(Mode::RoundTrip);
    let mut harness = DoorHarness::connect(fake.port(), TOKEN).expect("connect to the fake door");

    let outcome = harness
        .run(&step_request(PROMPT))
        .expect("a protocol-4 door completes the step");
    assert!(
        matches!(outcome, StepOutcome::Done { ref text, .. } if text == "ok"),
        "expected Done, got {outcome:?}"
    );

    let records = fake.records();
    let ping = records
        .iter()
        .find(|record| record.cmd == "ping")
        .expect("the client authenticates and then pings before any command");
    assert_eq!(ping.frame.get("id"), Some(&json!(1)));
    assert!(
        records[0].cmd == "ping",
        "the ping must precede the catalog read: {records:#?}"
    );
    assert!(
        records
            .iter()
            .any(|record| record.cmd == "harness" && record.method.as_deref() == Some("create")),
        "the accepted door still drives Flow's harness create path"
    );
}

#[test]
fn an_old_v3_door_is_rejected_with_a_restart_or_update_message() {
    let fake = FakeDoor::start_with_identity(Mode::RoundTrip, FakeIdentity::Protocol3);
    let error = DoorClient::connect(fake.port(), TOKEN)
        .err()
        .expect("a protocol-3 door must be rejected");
    match error {
        Error::DoorUnavailable(reason) => {
            assert!(
                reason.contains("protocol 3")
                    && (reason.contains("update") || reason.contains("restart")),
                "the refusal names the old protocol and the repair: {reason}"
            );
        }
        other => panic!("an old v3 door is typed DoorUnavailable: {other:?}"),
    }
    assert!(
        !fake
            .records()
            .iter()
            .any(|record| record.cmd == "harness" || record.cmd == "models"),
        "a rejected door is never used for a catalog read or a session"
    );
}

#[test]
fn an_unknown_door_owner_is_rejected_without_using_it() {
    for identity in [
        FakeIdentity::ForeignApp,
        FakeIdentity::MissingVersion,
        FakeIdentity::MissingApp,
        FakeIdentity::PingRefused,
    ] {
        let fake = FakeDoor::start_with_identity(Mode::RoundTrip, identity);
        let error = DoorClient::connect(fake.port(), TOKEN)
            .err()
            .expect("an unknown owner must be rejected");
        match error {
            Error::DoorUnavailable(reason) => {
                assert!(
                    reason.contains("unknown process")
                        && (reason.contains("update") || reason.contains("restart")),
                    "the refusal names the unknown owner and the repair: {reason}"
                );
            }
            other => panic!("an unknown owner is typed DoorUnavailable: {other:?}"),
        }
        assert!(
            !fake.records().iter().any(|record| record.cmd == "harness"),
            "an unknown owner is never used for a session"
        );
    }
}

#[test]
fn an_auth_refusal_before_a_session_is_a_typed_door_unavailable() {
    let fake = FakeDoor::start(Mode::RoundTrip);
    let error = DoorClient::connect(fake.port(), "not-the-token")
        .err()
        .expect("a refused token must fail the handshake");
    match error {
        Error::DoorUnavailable(reason) => assert!(
            reason.contains("refused authentication"),
            "the refusal is typed unavailable and names the auth failure: {reason}"
        ),
        other => panic!("a refused token is typed DoorUnavailable: {other:?}"),
    }
    assert!(
        !fake.records().iter().any(|record| record.cmd == "harness"),
        "a refused connection is never used for a session"
    );
}

/// One run-dispatch start through the ensure factory.
#[cfg(unix)]
fn ensure_runner(
    install: &HomeInstall,
    issue: &Path,
    workflow: &str,
    timeout: Duration,
) -> Runner<DoorHarness> {
    let factory =
        DoorHarnessFactory::ensure_started_within(&install.agent_dir, &install.registry, timeout);
    runner_with_workflow(workflow, issue, factory)
}

#[cfg(unix)]
#[test]
fn run_dispatch_starts_the_fake_cli_once_and_never_the_gui() {
    let scratch = Scratch::new();
    let install = HomeInstall::new(&scratch, true);
    let fake = FakeDoor::start(Mode::RoundTrip);
    install.set_companion(&install.publish_on_serve(fake.port(), TOKEN));
    let issue = issue_dir(&scratch);
    let mut runner = ensure_runner(
        &install,
        &issue,
        TWO_HARNESS_WORKFLOW,
        Duration::from_secs(3),
    );

    assert_eq!(runner.run().expect("run"), RunStatus::Done);
    assert_eq!(
        install.spawns(),
        1,
        "two dispatched harness steps share one companion start"
    );
    install.assert_gui_never_launched();

    let records = fake.records();
    assert!(
        records.iter().any(|record| record.cmd == "ping"),
        "the spawned door was verified as protocol 4"
    );
    assert_eq!(
        records
            .iter()
            .filter(|record| {
                record.cmd == "harness" && record.method.as_deref() == Some("create")
            })
            .count(),
        2,
        "one create per dispatched step"
    );
    assert_eq!(
        records
            .iter()
            .filter(|record| {
                record.cmd == "harness" && record.method.as_deref() == Some("send_prompt")
            })
            .count(),
        2,
        "one send_prompt per dispatched step"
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
            "Flow must never send `{forbidden}`: {records:#?}"
        );
    }
}

#[cfg(unix)]
#[test]
fn a_gate_only_run_never_starts_the_companion() {
    let scratch = Scratch::new();
    let install = HomeInstall::new(&scratch, true);
    let fake = FakeDoor::start(Mode::RoundTrip);
    install.set_companion(&install.publish_on_serve(fake.port(), TOKEN));
    let issue = issue_dir(&scratch);
    let mut runner = ensure_runner(&install, &issue, GATE_WORKFLOW, Duration::from_millis(500));

    assert_eq!(runner.run().expect("run"), RunStatus::Done);
    assert_eq!(
        install.spawns(),
        0,
        "a run that dispatches no harness step touches no door and starts no CLI"
    );
    install.assert_gui_never_launched();
    assert!(fake.records().is_empty(), "no door connection was made");
}

#[cfg(unix)]
#[test]
fn the_catalog_read_is_passive_and_never_starts_the_companion() {
    let scratch = Scratch::new();
    let install = HomeInstall::new(&scratch, true);
    let fake = FakeDoor::start(Mode::RoundTrip);
    install.set_companion(&install.publish_on_serve(fake.port(), TOKEN));
    publish_endpoint(&install.agent_dir, fake.port(), TOKEN);

    let catalog = read_catalog_in(&install.agent_dir).expect("read the live catalog");
    assert!(
        catalog
            .iter()
            .any(|harness| harness.id == HARNESS && harness.available),
        "the catalog lists the enabled available harness"
    );
    assert_eq!(
        install.spawns(),
        0,
        "a catalog read never starts the headless CLI"
    );
    install.assert_gui_never_launched();
    let records = fake.records();
    assert!(records.iter().any(|record| record.cmd == "ping"));
    assert!(
        records.iter().any(|record| {
            record.cmd == "harness" && record.method.as_deref() == Some("metadata")
        })
    );
    assert!(records.iter().any(|record| record.cmd == "models"));
    assert!(
        !records.iter().any(|record| {
            record.cmd == "harness" && record.method.as_deref() == Some("create")
        }),
        "a catalog read creates no session"
    );

    // With no endpoint at all the read stays passive too: it reports the named
    // unavailable state instead of starting anything.
    let _ = fs::remove_file(install.agent_dir.join("ipc.token"));
    let _ = fs::remove_file(install.agent_dir.join("ipc.port"));
    let error = read_catalog_in(&install.agent_dir).err().expect("no door");
    assert!(
        matches!(error, Error::DoorUnavailable(_)),
        "an absent door is typed unavailable: {error:?}"
    );
    assert_eq!(
        install.spawns(),
        0,
        "a missing door never makes a catalog read start it"
    );
    install.assert_gui_never_launched();
}

#[cfg(unix)]
fn assert_waiting_without_a_session(issue: &Path, expected: &str) {
    let record = run_record(issue);
    assert_eq!(record.front.get("status"), Some("waiting"));
    assert_eq!(
        record.front.get("waiting_for"),
        Some("warp-agent"),
        "a pre-session startup failure keeps the waiting gate"
    );
    assert!(
        record.body.contains(expected),
        "the wait names the reason `{expected}`: {}",
        record.body
    );
    assert!(
        !record.body.contains("| code |"),
        "no attempt was spent: {}",
        record.body
    );
    assert!(
        !issue.join("sessions/code.md").exists(),
        "no session was created when the runtime was unavailable"
    );
    assert!(
        !issue.join("repairs").exists(),
        "a pre-session start failure writes no repair"
    );
}

#[cfg(unix)]
#[test]
fn pre_session_startup_failures_wait_without_creating_a_session() {
    // Missing companion: the registry names a GUI but no warp-agent-cli.
    {
        let scratch = Scratch::new();
        let install = HomeInstall::new(&scratch, false);
        let issue = issue_dir(&scratch);
        let mut runner = ensure_runner(
            &install,
            &issue,
            HARNESS_WORKFLOW,
            Duration::from_millis(500),
        );
        assert_eq!(runner.run().expect("run"), RunStatus::Waiting);
        assert_waiting_without_a_session(&issue, "warp-agent-cli is missing");
        install.assert_gui_never_launched();
    }
    // Spawn failure: the companion exists but cannot be executed.
    {
        let scratch = Scratch::new();
        let install = HomeInstall::new(&scratch, true);
        install.set_companion("#!/nonexistent/warp-agent-cli\n");
        let issue = issue_dir(&scratch);
        let mut runner = ensure_runner(&install, &issue, HARNESS_WORKFLOW, Duration::from_secs(1));
        assert_eq!(runner.run().expect("run"), RunStatus::Waiting);
        assert_waiting_without_a_session(&issue, "could not start");
        install.assert_gui_never_launched();
    }
    // Timeout: the spawned CLI records its start and exits without publishing.
    {
        let scratch = Scratch::new();
        let install = HomeInstall::new(&scratch, true);
        install.set_companion(&format!(
            "#!/bin/sh\nprintf 'spawned\\n' >> {}\nexit 0\n",
            sh_quote(&install.spawn_marker)
        ));
        let issue = issue_dir(&scratch);
        let mut runner = ensure_runner(
            &install,
            &issue,
            HARNESS_WORKFLOW,
            Duration::from_millis(400),
        );
        assert_eq!(runner.run().expect("run"), RunStatus::Waiting);
        assert_waiting_without_a_session(&issue, "answered within");
        assert_eq!(install.spawns(), 1);
        install.assert_gui_never_launched();
    }
    // An old v3 owner: never spawned against, never used for a session.
    {
        let scratch = Scratch::new();
        let install = HomeInstall::new(&scratch, true);
        let fake = FakeDoor::start_with_identity(Mode::RoundTrip, FakeIdentity::Protocol3);
        install.set_companion(&install.publish_on_serve(fake.port(), TOKEN));
        publish_endpoint(&install.agent_dir, fake.port(), TOKEN);
        let issue = issue_dir(&scratch);
        let mut runner = ensure_runner(
            &install,
            &issue,
            HARNESS_WORKFLOW,
            Duration::from_millis(500),
        );
        assert_eq!(runner.run().expect("run"), RunStatus::Waiting);
        assert_waiting_without_a_session(&issue, "protocol 3");
        assert_eq!(
            install.spawns(),
            0,
            "an old GUI door is reported, never replaced or killed"
        );
        install.assert_gui_never_launched();
        assert!(
            !fake
                .records()
                .iter()
                .any(|record| { record.cmd == "harness" || record.cmd == "models" }),
            "the old door was not used for a catalog read or a session"
        );
    }
    // An unknown owner is rejected the same way.
    {
        let scratch = Scratch::new();
        let install = HomeInstall::new(&scratch, true);
        let fake = FakeDoor::start_with_identity(Mode::RoundTrip, FakeIdentity::ForeignApp);
        install.set_companion(&install.publish_on_serve(fake.port(), TOKEN));
        publish_endpoint(&install.agent_dir, fake.port(), TOKEN);
        let issue = issue_dir(&scratch);
        let mut runner = ensure_runner(
            &install,
            &issue,
            HARNESS_WORKFLOW,
            Duration::from_millis(500),
        );
        assert_eq!(runner.run().expect("run"), RunStatus::Waiting);
        assert_waiting_without_a_session(&issue, "unknown process");
        assert_eq!(install.spawns(), 0);
        install.assert_gui_never_launched();
    }
    // A token that keeps being refused is unavailable too, not a failed
    // attempt, and the live listener is never raced by a spawned CLI.
    {
        let scratch = Scratch::new();
        let install = HomeInstall::new(&scratch, true);
        let fake = FakeDoor::start(Mode::RoundTrip);
        install.set_companion(&install.publish_on_serve(fake.port(), "another-token"));
        publish_endpoint(&install.agent_dir, fake.port(), "wrong-token");
        let issue = issue_dir(&scratch);
        let mut runner = ensure_runner(
            &install,
            &issue,
            HARNESS_WORKFLOW,
            Duration::from_millis(400),
        );
        assert_eq!(runner.run().expect("run"), RunStatus::Waiting);
        assert_waiting_without_a_session(&issue, "refused the token");
        assert_eq!(
            install.spawns(),
            0,
            "a live listener refusing the token is not spawned against"
        );
        install.assert_gui_never_launched();
        assert!(
            !fake.records().iter().any(|record| record.cmd == "harness"),
            "the refused token never opened a session"
        );
    }
}

#[cfg(unix)]
#[test]
fn a_token_rotation_while_starting_is_retried_with_fresh_endpoint_reads() {
    let scratch = Scratch::new();
    let install = HomeInstall::new(&scratch, true);
    let fake = FakeDoor::start_rotating(
        Mode::RoundTrip,
        "rotated-token",
        install.agent_dir.join("ipc.token"),
    );
    install.set_companion(&install.publish_on_serve(fake.port(), TOKEN));
    let issue = issue_dir(&scratch);
    let mut runner = ensure_runner(&install, &issue, HARNESS_WORKFLOW, Duration::from_secs(3));

    assert_eq!(
        runner.run().expect("run"),
        RunStatus::Done,
        "a token rotation between ensure and connect is retried, not a failed run"
    );
    assert_eq!(
        install.spawns(),
        1,
        "the rotation does not spawn a second CLI"
    );
    install.assert_gui_never_launched();
    assert_eq!(
        fs::read_to_string(install.agent_dir.join("ipc.token"))
            .expect("rotated token")
            .trim(),
        "rotated-token"
    );
    let records = fake.records();
    assert!(
        records.iter().filter(|record| record.cmd == "ping").count() >= 3,
        "the probe, the ensure retry and the final connect each verify protocol 4: {records:#?}"
    );
    assert!(
        records.iter().any(|record| {
            record.cmd == "harness" && record.method.as_deref() == Some("create")
        })
    );
    assert!(records.iter().any(|record| {
        record.cmd == "harness" && record.method.as_deref() == Some("send_prompt")
    }));
}

#[cfg(unix)]
#[test]
fn a_post_session_transport_loss_through_ensure_stays_a_failed_attempt() {
    let scratch = Scratch::new();
    let install = HomeInstall::new(&scratch, true);
    let fake = FakeDoor::start(Mode::CloseOnPrompt);
    install.set_companion(&install.publish_on_serve(fake.port(), TOKEN));
    let issue = issue_dir(&scratch);
    let mut runner = ensure_runner(&install, &issue, HARNESS_WORKFLOW, Duration::from_secs(3));

    assert_eq!(
        runner.run().expect("run"),
        RunStatus::Blocked,
        "a transport loss after the session exists is a failed attempt, not unavailable"
    );
    let record = run_record(&issue);
    assert_eq!(record.front.get("status"), Some("blocked"));
    assert_eq!(
        record.front.get("waiting_for"),
        None,
        "the post-session loss is not converted into the waiting gate"
    );
    assert!(
        issue.join("sessions/code.md").is_file(),
        "the existing failed-session record path still runs"
    );
    let repair = fs::read_to_string(issue.join("repairs/01.md")).expect("repair written");
    assert!(
        repair.contains("connection") && repair.contains("closed"),
        "the repair names the transport loss: {repair}"
    );
    assert_eq!(install.spawns(), 1);
    install.assert_gui_never_launched();
}

/// The code lines of a source file, without line comments or doc comments.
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
fn flow_only_uses_its_owned_harness_path_and_never_forbidden_door_verbs() {
    let door = code_text(include_str!("../src/door.rs"));
    let harness = code_text(include_str!("../src/harness.rs"));
    assert!(
        door.contains("\"create\""),
        "Flow still creates its own session"
    );
    assert!(
        door.contains("\"send_prompt\""),
        "Flow still sends its own prompt"
    );
    for (name, code) in [("door.rs", door), ("harness.rs", harness)] {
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
                "{name} must not use `{forbidden}`; Flow owns its sessions through harness \
                 create/send_prompt only"
            );
        }
        assert!(
            !code.contains("Command::new") && !code.contains("process::Command"),
            "{name} must not spawn a process directly; the shared kit helper owns companion starts"
        );
    }
}

#[test]
fn run_dispatch_uses_the_shared_ensure_and_passive_paths_stay_passive() {
    let host = code_text(include_str!("../../../src/host.rs"));
    assert!(
        host.contains("DoorHarnessFactory::ensure_started()"),
        "the app host driver ensures the headless runtime on run dispatch"
    );
    assert!(
        !host.contains("DoorHarnessFactory::local()"),
        "the app host driver must not use the passive factory"
    );

    let cli = code_text(include_str!("../../../src/bin/warp-flow-cli.rs"));
    assert!(
        cli.contains("DoorHarnessFactory::ensure_started()"),
        "warp-flow-cli run dispatch ensures the headless runtime"
    );
    assert!(
        !cli.contains("DoorHarnessFactory::local()"),
        "warp-flow-cli must not use the passive factory for run dispatch"
    );
    let dry_run = cli.find("if dry_run").expect("the CLI's dry-run branch");
    let ensure = cli
        .find("DoorHarnessFactory::ensure_started()")
        .expect("the CLI's ensure factory");
    assert!(
        dry_run < ensure,
        "the dry-run return must precede any ensure factory"
    );

    let workflow = code_text(include_str!("../../../src/ui/screens/workflow.rs"));
    assert!(
        workflow.contains("read_catalog()"),
        "the workflow editor reads the catalog passively"
    );
    assert!(
        !workflow.contains("ensure_started"),
        "the workflow editor must not start the headless runtime from a render/catalog path"
    );

    let author = code_text(include_str!("../../../src/author_host.rs"));
    assert!(
        author.contains("DoorClient::ensure_started()"),
        "the authoring host ensures the headless runtime only on its explicit Generate worker"
    );
    assert!(
        !author.contains("DoorClient::local") && !author.contains("DoorClient::connect"),
        "the authoring host connects through the explicit ensure path, not a passive connect"
    );

    // No UI source path may trigger a start at all.
    let ui_dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../src/ui");
    let mut pending = vec![ui_dir];
    while let Some(dir) = pending.pop() {
        for entry in fs::read_dir(&dir).expect("the UI source directory") {
            let path = entry.expect("UI directory entry").path();
            if path.is_dir() {
                pending.push(path);
            } else if path.extension().and_then(|extension| extension.to_str()) == Some("rs") {
                let source = fs::read_to_string(&path).expect("UI source");
                let code = code_text(&source);
                assert!(
                    !code.contains("ensure_started")
                        && !code.contains("DoorHarnessFactory::ensure"),
                    "{} must not start the runtime from a UI/render path",
                    path.display()
                );
            }
        }
    }

    // Across the whole app source tree, `ensure_started` is allowed only on
    // the explicit action paths: the run host driver, the CLI's real run, the
    // authoring host's explicit Generate worker and the isolation chat's
    // explicit Send turn. Everything else — watch, catalog, render and passive
    // reads — stays passive.
    let src_dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../src");
    let allowed = [
        "author_host.rs",
        "bin/warp-flow-cli.rs",
        "host.rs",
        "isolation_chat_host.rs",
    ];
    let mut pending = vec![src_dir.clone()];
    while let Some(dir) = pending.pop() {
        for entry in fs::read_dir(&dir).expect("the app source directory") {
            let path = entry.expect("app source directory entry").path();
            if path.is_dir() {
                pending.push(path);
            } else if path.extension().and_then(|extension| extension.to_str()) == Some("rs") {
                let relative = path
                    .strip_prefix(&src_dir)
                    .expect("a source path under src")
                    .to_string_lossy()
                    .replace('\\', "/");
                let source = fs::read_to_string(&path).expect("app source");
                let code = code_text(&source);
                if code.contains("ensure_started") {
                    assert!(
                        allowed.contains(&relative.as_str()),
                        "{relative} may not call ensure_started; only the explicit run/CLI, \
                         authoring-host and isolation-chat action paths may start the headless \
                         runtime"
                    );
                }
            }
        }
    }
}

#[test]
fn an_mcp_off_step_disables_mcp_before_create_and_restores_it_afterward() {
    let fake = FakeDoor::start(Mode::RoundTrip);
    let mut harness = DoorHarness::connect(fake.port(), TOKEN).expect("connect to the fake door");
    let mut request = step_request(PROMPT);
    request.step.disable_mcp = true;
    harness.run(&request).expect("the MCP-off step completes");

    let records = fake.records();
    let mcp_indices: Vec<usize> = records
        .iter()
        .enumerate()
        .filter(|(_, r)| r.cmd == "harness" && r.method.as_deref() == Some("mcp_set"))
        .map(|(i, _)| i)
        .collect();
    assert_eq!(
        mcp_indices.len(),
        2,
        "one disable and one restore: {mcp_indices:?}"
    );
    let off = &records[mcp_indices[0]].frame["params"];
    let on = &records[mcp_indices[1]].frame["params"];
    assert_eq!(off["enabled"], json!(false));
    assert_eq!(on["enabled"], json!(true));

    let create_idx = records
        .iter()
        .position(|r| r.cmd == "harness" && r.method.as_deref() == Some("create"))
        .expect("create was sent");
    let prompt_idx = records
        .iter()
        .position(|r| r.cmd == "harness" && r.method.as_deref() == Some("send_prompt"))
        .expect("send_prompt was sent");
    assert!(mcp_indices[0] < create_idx, "MCP off must precede create");
    assert!(
        mcp_indices[1] > prompt_idx,
        "MCP restore must follow the turn"
    );
    assert_eq!(
        off["directory"], records[create_idx].frame["params"]["directory"],
        "both calls target the step's workspace directory"
    );
}

#[test]
fn an_mcp_off_step_restores_mcp_when_the_prompt_is_refused() {
    let fake = FakeDoor::start(Mode::PromptError);
    let mut harness = DoorHarness::connect(fake.port(), TOKEN).expect("connect to the fake door");
    let mut request = step_request(PROMPT);
    request.step.disable_mcp = true;
    assert!(
        harness.run(&request).is_err(),
        "a refused prompt fails the run call"
    );

    let values: Vec<Value> = fake
        .records()
        .iter()
        .filter(|r| r.cmd == "harness" && r.method.as_deref() == Some("mcp_set"))
        .map(|r| r.frame["params"]["enabled"].clone())
        .collect();
    assert_eq!(values, vec![json!(false), json!(true)]);
}

#[test]
fn an_mcp_off_step_fails_closed_when_the_door_cannot_disable_mcp() {
    let fake = FakeDoor::start(Mode::McpOffRefused);
    let mut harness = DoorHarness::connect(fake.port(), TOKEN).expect("connect to the fake door");
    let mut request = step_request(PROMPT);
    request.step.disable_mcp = true;
    let error = harness
        .run(&request)
        .expect_err("an unenforceable disable_mcp must fail the step");
    assert!(
        error.to_string().contains("mcp") || error.to_string().contains("unsupported"),
        "the refusal reason names MCP: {error}"
    );
    let records = fake.records();
    assert!(
        !records
            .iter()
            .any(|r| r.cmd == "harness" && r.method.as_deref() == Some("create")),
        "no session may be created when MCP could not be turned off"
    );
    let mcp_calls = records
        .iter()
        .filter(|r| r.cmd == "harness" && r.method.as_deref() == Some("mcp_set"))
        .count();
    assert_eq!(mcp_calls, 1, "only the failed disable call was sent");
}

#[test]
fn a_step_without_disable_mcp_never_calls_mcp_set() {
    let fake = FakeDoor::start(Mode::RoundTrip);
    let mut harness = DoorHarness::connect(fake.port(), TOKEN).expect("connect to the fake door");
    harness
        .run(&step_request(PROMPT))
        .expect("normal round trip");
    assert!(
        !fake
            .records()
            .iter()
            .any(|r| r.cmd == "harness" && r.method.as_deref() == Some("mcp_set"))
    );
}
