//! A client for warp-agent's door and the [`Harness`] over it.
//!
//! The measured contract is in `.scratch/warp-flow/spike/FINDINGS.md` in the
//! suite: subscribe before create, learn the session id from a push, `part`
//! frames are snapshots, and the transcript is the authoritative text.
//!
//! [`DoorClient`] owns one authenticated NDJSON connection and one reader
//! thread. Answer frames are routed to the request that is waiting for their
//! `id`; id-less `{"event":…}` frames are queued for
//! [`DoorClient::next_event`]. [`DoorHarness`] runs one workflow step as one
//! harness session: `harness metadata` and `models` pick the backend, honouring
//! the harness, model and effort the step declares, `harness start` attaches
//! the event pump, a broad subscription learns the new session id from the
//! `session-changed` push (the create reply cannot carry it), and a narrow
//! subscription carries the prompt and the idle status. The transcript, never
//! the prompt echo, supplies the text.
//!
//! The client requires protocol 4 from a `warp-agent` host: after
//! authentication it pings the door and rejects an old/unknown owner with a
//! named error instead of using it. [`DoorClient::local`] is passive and never
//! starts anything; [`DoorClient::ensure_started`] is for run dispatch only
//! and starts the registered `warp-agent-cli` through the shared kit helper.
//!
//! The client never calls `open-workspace` and never uses `run-prompt`: a
//! session created with `harness create` does not become a workspace row in
//! the owner's app, which is what the engine wants.

use std::collections::{HashMap, HashSet};
use std::fmt;
use std::fs;
use std::io::{self, BufRead, BufReader, Read, Write};
use std::net::{Shutdown, SocketAddr, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde_json::{Map, Value, json};
use warpui_kit_platform::door as kit_door;

use crate::graph::Step;
use crate::harness::{Harness, SessionProgress, SessionRecord, StepOutcome, StepRequest};
use crate::isolation::Policy;
use crate::isolation::materialize::{self, MachineEnv, SystemRunner};
use crate::{Error, Result};

/// How long the door gets to answer one request.
///
/// Every door verb answers within 60 s (`ANSWER_TIMEOUT` in warp-agent), so
/// this client deadline sees the door's own answer instead of racing it with a
/// shorter one.
const REQUEST_TIMEOUT: Duration = Duration::from_secs(60);

/// How long connecting and reading the welcome may take.
const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(10);

/// The `app` a protocol-4 door must identify itself as on `ping`.
const DOOR_APP: &str = "warp-agent";

/// The request id of the protocol handshake's only command.
const HANDSHAKE_PING_ID: u64 = 1;

/// How many unsolicited pushes are skipped while waiting for the ping answer.
const HANDSHAKE_SKIP_LIMIT: usize = 64;

/// The cap on waiting for the push that names a freshly created session.
const SESSION_TIMEOUT: Duration = Duration::from_secs(20);

/// How long a prompted session may go without pushing anything before it is
/// treated as stuck.
///
/// Silence is the signal, not elapsed time: a working turn streams `part`,
/// `message` and `tool` frames, so a session that is quiet for fifteen minutes
/// is hung rather than thinking — long enough for one cold compile inside a
/// tool call, which pushes nothing until it settles.
///
/// It must outlast the harness shell tool's own ten-minute timeout: a hung
/// command must return its timeout to the session so the session can act on
/// it, instead of the engine cutting the turn first and retrying blind.
///
/// This was 90 s measured on an idle wait that only counted `session-status
/// idle`, which killed every real analysis at the cap while it was still
/// pushing frames.
const IDLE_SILENCE: Duration = Duration::from_secs(900);

/// The cap on one prompted turn, however busy the session looks.
///
/// A step is an agent session, so it is budgeted like the longest gate (the
/// clippy gate here allows 1800 s) rather than like a request.
const TURN_TIMEOUT: Duration = Duration::from_secs(3600);

/// How long `local` waits for an endpoint file that is mid-write.
const ENDPOINT_RETRY: Duration = Duration::from_secs(1);

/// The polling interval while an endpoint file is mid-write.
const ENDPOINT_POLL: Duration = Duration::from_millis(25);

/// The delay between retries while a just-started runtime rotates its
/// endpoint/token.
const ENSURE_RETRY_INTERVAL: Duration = Duration::from_millis(50);

/// The largest welcome line accepted before the handshake is refused.
const MAX_WELCOME: usize = 64 * 1024;

/// How much partial transcript text a blocked reason quotes.
const REASON_TEXT_LIMIT: usize = 280;

/// The waiting requests, by wire id; the reader thread answers them.
type Pending = Arc<Mutex<HashMap<u64, Sender<Value>>>>;

/// Why the reader thread stopped, filled in only once on failure.
type Failure = Arc<Mutex<Option<String>>>;

/// One failed pre-session connection attempt.
///
/// A passive caller reports [`AttemptFailure::Retry`] and
/// [`AttemptFailure::Rejected`] as [`Error::DoorUnavailable`];
/// [`AttemptFailure::Internal`] keeps its local error. The run-dispatch start
/// helper retries only [`AttemptFailure::Retry`], because a token rotation or a
/// host still starting is expected during a CLI start, while an old/unknown
/// owner is terminal and must never be replaced.
enum AttemptFailure {
    /// The endpoint/token rotated or the host is not ready yet.
    Retry(String),
    /// A live door speaks an old/unknown protocol or another app.
    Rejected(String),
    /// A local failure that is not a door availability problem.
    Internal(Error),
}

impl AttemptFailure {
    fn into_error(self) -> Error {
        match self {
            Self::Retry(reason) | Self::Rejected(reason) => Error::DoorUnavailable(reason),
            Self::Internal(error) => error,
        }
    }
}

/// One unsolicited push from the door, such as a `harness-event`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Event {
    frame: Value,
}

impl Event {
    /// Wrap one parsed push frame.
    fn new(frame: Value) -> Self {
        Self { frame }
    }

    /// The whole frame, exactly as the door sent it.
    pub fn frame(&self) -> &Value {
        &self.frame
    }

    /// The `event` field, such as `harness-event` or `status`.
    pub fn name(&self) -> Option<&str> {
        self.frame.get("event").and_then(Value::as_str)
    }

    /// The harness a `harness-event` belongs to.
    pub fn harness(&self) -> Option<&str> {
        self.frame.get("harness").and_then(Value::as_str)
    }

    /// The session a `harness-event` belongs to.
    pub fn session(&self) -> Option<&str> {
        self.frame.get("session").and_then(Value::as_str)
    }

    /// The `harness-event` type, such as `session-status` or `part`.
    pub fn kind(&self) -> Option<&str> {
        self.frame.get("type").and_then(Value::as_str)
    }

    /// The `data` object of a `harness-event`.
    pub fn data(&self) -> Option<&Value> {
        self.frame.get("data")
    }

    /// The `data.state` of a `session-status` event.
    pub fn state(&self) -> Option<&str> {
        self.data()
            .and_then(|data| data.get("state"))
            .and_then(Value::as_str)
    }

    /// The `data.title` of a session event.
    pub fn title(&self) -> Option<&str> {
        self.data()
            .and_then(|data| data.get("title"))
            .and_then(Value::as_str)
    }

    /// Whether this push is a `harness-event` rather than a `status` push.
    pub fn is_harness_event(&self) -> bool {
        self.name() == Some("harness-event")
    }
}

/// One authenticated NDJSON connection to warp-agent's door.
///
/// The connection is created by [`DoorClient::connect`] or
/// [`DoorClient::local`]. A single reader thread lives with the client and is
/// stopped by its `Drop`; a dead connection turns every later request into an
/// [`Error::Harness`] instead of a panic.
pub struct DoorClient {
    writer: Mutex<TcpStream>,
    pending: Pending,
    events: Receiver<Event>,
    next_id: AtomicU64,
    closed: Arc<AtomicBool>,
    failure: Failure,
    reader: Option<JoinHandle<()>>,
    endpoint: PassiveEndpoint,
}

/// Where an already-connected client dialed, so a closed connection can make
/// one passive reconnect attempt to the same port without spawning anything.
#[derive(Debug, Clone)]
struct PassiveEndpoint {
    port: u16,
    token: String,
}

impl fmt::Debug for DoorClient {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("DoorClient")
            .field("closed", &self.is_closed())
            .finish_non_exhaustive()
    }
}

impl DoorClient {
    /// Connect to `127.0.0.1:port` and authenticate with `token`.
    ///
    /// The token is the only thing sent before the door's welcome: it is the
    /// first line, and its answer carries no `id`. After authentication the
    /// client pings the door and requires protocol 4 from `warp-agent`; an old
    /// v3/unknown owner is refused with a named [`Error::DoorUnavailable`]
    /// instead of being used. Connection, authentication and protocol failures
    /// before a session exists are typed unavailable; a local socket/encoding
    /// failure keeps its [`Error::Harness`].
    pub fn connect(port: u16, token: &str) -> Result<Self> {
        Self::connect_within(port, token, HANDSHAKE_TIMEOUT).map_err(AttemptFailure::into_error)
    }

    /// One connection attempt with an explicit handshake deadline.
    fn connect_within(
        port: u16,
        token: &str,
        timeout: Duration,
    ) -> std::result::Result<Self, AttemptFailure> {
        let timeout = timeout.max(Duration::from_millis(1));
        let address = SocketAddr::from(([127, 0, 0, 1], port));
        let mut stream = TcpStream::connect_timeout(&address, timeout).map_err(|error| {
            AttemptFailure::Retry(format!(
                "connecting to the door at {address} failed: {error}"
            ))
        })?;
        stream.set_read_timeout(Some(timeout)).map_err(|error| {
            AttemptFailure::Internal(Error::Harness(format!(
                "setting the door handshake timeout failed: {error}"
            )))
        })?;
        stream.set_write_timeout(Some(timeout)).map_err(|error| {
            AttemptFailure::Internal(Error::Harness(format!(
                "setting the door handshake timeout failed: {error}"
            )))
        })?;

        let auth = json!({"auth": token});
        let mut line = serde_json::to_vec(&auth).map_err(|error| {
            AttemptFailure::Internal(Error::Harness(format!(
                "encoding the door auth failed: {error}"
            )))
        })?;
        line.push(b'\n');
        stream.write_all(&line).map_err(|error| {
            AttemptFailure::Retry(format!("sending the door auth failed: {error}"))
        })?;
        stream.flush().map_err(|error| {
            AttemptFailure::Retry(format!("sending the door auth failed: {error}"))
        })?;

        let welcome_line = read_limited_line(&mut stream).map_err(|error| {
            AttemptFailure::Retry(format!("reading the door welcome failed: {error}"))
        })?;
        let welcome: Value = serde_json::from_str(&welcome_line)
            .map_err(|_| AttemptFailure::Rejected(unknown_owner("its welcome is not JSON")))?;
        if welcome.get("ok") != Some(&Value::Bool(true)) {
            return Err(AttemptFailure::Retry(format!(
                "the door refused authentication: {welcome}"
            )));
        }
        verify_protocol(&mut stream)?;
        stream.set_read_timeout(None).map_err(|error| {
            AttemptFailure::Internal(Error::Harness(format!(
                "clearing the door handshake timeout failed: {error}"
            )))
        })?;
        // The reader is allowed to block until the door speaks; a write gets
        // the same deadline as the answer it precedes, so a wedged socket
        // cannot hang a request before its `recv_timeout` even starts.
        stream
            .set_write_timeout(Some(REQUEST_TIMEOUT))
            .map_err(|error| {
                AttemptFailure::Internal(Error::Harness(format!(
                    "setting the door write timeout failed: {error}"
                )))
            })?;

        let pending: Pending = Arc::new(Mutex::new(HashMap::new()));
        let failure: Failure = Arc::new(Mutex::new(None));
        let closed = Arc::new(AtomicBool::new(false));
        let (event_sender, event_receiver) = mpsc::channel();
        let reader_stream = stream.try_clone().map_err(|error| {
            AttemptFailure::Internal(Error::Harness(format!(
                "cloning the door connection failed: {error}"
            )))
        })?;

        let thread_pending = Arc::clone(&pending);
        let thread_failure = Arc::clone(&failure);
        let thread_closed = Arc::clone(&closed);
        let reader = thread::Builder::new()
            .name("warp-flow-door".to_owned())
            .spawn(move || {
                reader_loop(
                    reader_stream,
                    thread_pending,
                    event_sender,
                    thread_closed,
                    thread_failure,
                );
            })
            .map_err(|error| {
                AttemptFailure::Internal(Error::Harness(format!(
                    "starting the door reader failed: {error}"
                )))
            })?;

        Ok(Self {
            writer: Mutex::new(stream),
            pending,
            events: event_receiver,
            next_id: AtomicU64::new(0),
            closed,
            failure,
            reader: Some(reader),
            endpoint: PassiveEndpoint {
                port,
                token: token.to_owned(),
            },
        })
    }

    /// Connect to the endpoint warp-agent publishes under `~/.warp/agent`.
    ///
    /// The token is read first (`ipc.token` then `ipc.port`): warp-agent
    /// publishes the token before the port, so a port that exists implies a
    /// complete token. Both files are retried briefly, because the publisher
    /// may be caught mid-write. This is a passive connect: it never starts the
    /// runtime and is safe for catalog/read paths; run dispatch uses
    /// [`DoorClient::ensure_started`].
    pub fn local() -> Result<Self> {
        let directory = published_agent_dir()?;
        Self::local_in(&directory)
    }

    /// Connect passively to the endpoint directory `agent_dir`.
    ///
    /// This is the test seam for [`DoorClient::local`]; it never starts a
    /// runtime.
    pub fn local_in(agent_dir: &Path) -> Result<Self> {
        let (port, token) = Self::local_endpoint_in(agent_dir)?;
        Self::connect(port, &token)
    }

    /// Read the published endpoint without connecting to it.
    ///
    /// Returns the port and the token. Home is resolved with the kit's
    /// platform precedence (`USERPROFILE` first on Windows, `HOME` first
    /// elsewhere), skipping empty values, so the client and the spawned host
    /// always read the same directory.
    pub fn local_endpoint() -> Result<(u16, String)> {
        let directory = published_agent_dir()?;
        Self::local_endpoint_in(&directory)
    }

    /// Read the endpoint published in `agent_dir` without connecting to it.
    pub fn local_endpoint_in(agent_dir: &Path) -> Result<(u16, String)> {
        Self::local_endpoint_in_within(agent_dir, ENDPOINT_RETRY)
    }

    fn local_endpoint_in_within(agent_dir: &Path, wait: Duration) -> Result<(u16, String)> {
        let deadline = Instant::now() + wait.max(Duration::from_millis(1));
        let port_path = agent_dir.join("ipc.port");
        let token_path = agent_dir.join("ipc.token");

        let token = read_endpoint_value(&token_path, deadline)?;
        let port_text = read_endpoint_value(&port_path, deadline)?;
        let port: u16 = port_text.parse().map_err(|_| {
            Error::DoorUnavailable(format!(
                "the door endpoint file {} does not hold a TCP port: {port_text:?}",
                port_path.display()
            ))
        })?;
        if port == 0 {
            return Err(Error::DoorUnavailable(format!(
                "the door endpoint file {} holds port 0",
                port_path.display()
            )));
        }
        Ok((port, token))
    }

    /// Ensure a protocol-4 headless runtime is reachable and connect to it.
    ///
    /// **Run dispatch only.** This blocks and may spawn the registered
    /// `warp-agent-cli serve` once through the shared companion helper when no
    /// protocol-4 host answers. It never launches the GUI and never replaces
    /// an old/unknown owner. Never call it from a render, catalog or watcher
    /// path; those use passive [`DoorClient::local`] or
    /// [`read_catalog`].
    ///
    /// Missing companion, spawn failure, old/unknown door owner, persistent
    /// auth refusal and timeout all become a named
    /// [`Error::DoorUnavailable`] before any session exists.
    pub fn ensure_started() -> Result<Self> {
        let directory = published_agent_dir()?;
        let registry = warpui_kit_platform::registry::file();
        Self::ensure_started_within(
            &directory,
            &registry,
            warpui_kit_platform::agent::START_DEADLINE,
        )
    }

    /// Ensure a host is answering at `agent_dir`, resolving the companion
    /// through an explicit registry file.
    ///
    /// This is the test seam for [`DoorClient::ensure_started`]; it never
    /// touches the process's real home. A token rotation between the helper's
    /// probe and this client's connect is retried with fresh endpoint reads
    /// while the deadline lasts.
    pub fn ensure_started_within(
        agent_dir: &Path,
        registry_file: &Path,
        timeout: Duration,
    ) -> Result<Self> {
        let budget = timeout.max(Duration::from_millis(1));
        let deadline = Instant::now() + budget;
        let mut last_failure: Option<String> = None;
        loop {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                return Err(start_timeout_error(budget, last_failure.as_deref()));
            }
            if let Err(error) = warpui_kit_platform::agent::ensure_started_within(
                agent_dir,
                registry_file,
                remaining,
            ) {
                return Err(Error::DoorUnavailable(error.to_string()));
            }
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                return Err(start_timeout_error(budget, last_failure.as_deref()));
            }
            let (port, token) =
                match Self::local_endpoint_in_within(agent_dir, remaining.min(ENDPOINT_RETRY)) {
                    Ok(endpoint) => endpoint,
                    Err(error) => {
                        last_failure = Some(door_reason(&error));
                        sleep_before_retry(deadline);
                        continue;
                    }
                };
            match Self::connect_within(port, &token, remaining.min(HANDSHAKE_TIMEOUT)) {
                Ok(client) => return Ok(client),
                Err(AttemptFailure::Retry(reason)) => {
                    last_failure = Some(reason);
                    sleep_before_retry(deadline);
                }
                Err(failure) => return Err(failure.into_error()),
            }
        }
    }

    /// Send one request and wait for its answer.
    ///
    /// `params` is merged into the request frame, so `models` takes
    /// `{"refresh": false}` and `harness` takes `{"method": …,"params": …}`.
    /// The answer is the whole frame, with `ok` already `true`; a refusal is
    /// an [`Error::Harness`] carrying the door's exact body. A request that is
    /// not answered within 60 seconds is also an [`Error::Harness`].
    pub fn request(&self, cmd: &str, params: Value) -> Result<Value> {
        let mut frame = match params {
            Value::Object(map) => map,
            Value::Null => Map::new(),
            other => {
                return Err(Error::Harness(format!(
                    "the params for `{cmd}` are not a JSON object: {other}"
                )));
            }
        };
        let id = self
            .next_id
            .fetch_add(1, Ordering::Relaxed)
            .saturating_add(1);
        frame.insert("id".to_owned(), Value::from(id));
        frame.insert("cmd".to_owned(), Value::from(cmd));
        let mut encoded = serde_json::to_vec(&Value::Object(frame))
            .map_err(|error| Error::Harness(format!("encoding `{cmd}` failed: {error}")))?;
        encoded.push(b'\n');

        let (answer_sender, answer_receiver) = mpsc::channel();
        {
            // Check for a dead reader and register the waiter under the same
            // lock the reader takes on exit: either the reader clears this
            // waiter (and the request wakes with `Disconnected`), or this
            // request sees `closed` and fails now instead of after 60 s.
            let mut pending = lock(&self.pending);
            if self.is_closed() {
                return Err(Error::DoorUnavailable(format!(
                    "the door connection is closed: {}",
                    self.closed_reason()
                )));
            }
            pending.insert(id, answer_sender);
        }
        let written = {
            let mut writer = lock(&self.writer);
            writer.write_all(&encoded).and_then(|()| writer.flush())
        };
        if let Err(error) = written {
            lock(&self.pending).remove(&id);
            return Err(Error::DoorUnavailable(format!(
                "writing `{cmd}` to the door failed: {error}"
            )));
        }

        let answer = match answer_receiver.recv_timeout(REQUEST_TIMEOUT) {
            Ok(answer) => answer,
            Err(RecvTimeoutError::Timeout) => {
                lock(&self.pending).remove(&id);
                return Err(Error::Harness(format!(
                    "the door did not answer `{cmd}` within {REQUEST_TIMEOUT:?}"
                )));
            }
            Err(RecvTimeoutError::Disconnected) => {
                lock(&self.pending).remove(&id);
                return Err(Error::DoorUnavailable(format!(
                    "the door connection closed while waiting for `{cmd}`: {}",
                    self.closed_reason()
                )));
            }
        };

        if answer.get("ok") != Some(&Value::Bool(true)) {
            return Err(Error::Harness(format!(
                "the door refused `{cmd}`: {answer}"
            )));
        }
        Ok(answer)
    }

    /// Subscribe to a harness, and optionally to one session of it.
    ///
    /// The subscription id is chosen by the caller and echoed in every push
    /// the subscription matches, which is how several subscriptions on one
    /// connection are told apart.
    pub fn subscribe(
        &self,
        subscription: &str,
        harness: &str,
        session: Option<&str>,
    ) -> Result<()> {
        let mut params = json!({"subscription": subscription, "harness": harness});
        if let Some(session) = session {
            insert(&mut params, "session", session);
        }
        self.request("subscribe", params).map(|_| ())
    }

    /// Drop one subscription by its id.
    pub fn unsubscribe(&self, subscription: &str) -> Result<()> {
        self.request("unsubscribe", json!({"subscription": subscription}))
            .map(|_| ())
    }

    /// Wait up to `timeout` for the next unsolicited push.
    ///
    /// `None` means the timeout expired, the connection closed, or the reader
    /// stopped; [`DoorClient::is_closed`] tells the last two apart from the
    /// first. A closed connection never panics here.
    pub fn next_event(&self, timeout: Duration) -> Option<Event> {
        self.events.recv_timeout(timeout).ok()
    }

    /// Whether the reader thread has stopped, normally because the door
    /// closed the connection.
    pub fn is_closed(&self) -> bool {
        self.closed.load(Ordering::SeqCst)
    }

    /// Open one fresh passive connection to this client's endpoint: dials the
    /// same port and authenticates, never calling `ensure_started` or spawning
    /// a host. Used only by MCP restore when the step's socket has died.
    fn reconnect_passive(&self) -> Result<Self> {
        Self::connect(self.endpoint.port, &self.endpoint.token)
    }

    /// Why the reader stopped, for an error that mentions a dead connection.
    fn closed_reason(&self) -> String {
        let failure = lock(&self.failure);
        match failure.as_deref() {
            Some(reason) => reason.to_owned(),
            None => "the reader stopped without a reason".to_owned(),
        }
    }
}

impl Drop for DoorClient {
    fn drop(&mut self) {
        // A shutdown wakes the blocked reader; joining it keeps a client from
        // leaking a thread after the connection is no longer wanted.
        {
            let writer = lock(&self.writer);
            // The socket may already be gone; teardown is best effort.
            let _ = writer.shutdown(Shutdown::Both);
        }
        if let Some(reader) = self.reader.take() {
            let _ = reader.join();
        }
    }
}

/// How long [`DoorHarness`] waits for the asynchronous halves of a step.
///
/// The defaults are the measured caps (20 s for the create push) and the two
/// budgets a prompted turn gets: a silence window that progress resets, and a
/// hard ceiling on the whole turn. Tests shrink them so a timeout is observed
/// without waiting.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DoorTimeouts {
    /// How long a freshly created session may take to be named in a push.
    pub session: Duration,
    /// How long a prompted session may go without a push before it is stuck.
    pub idle: Duration,
    /// The cap on the whole prompted turn, however much it keeps pushing.
    pub turn: Duration,
}

impl Default for DoorTimeouts {
    fn default() -> Self {
        Self {
            session: SESSION_TIMEOUT,
            idle: IDLE_SILENCE,
            turn: TURN_TIMEOUT,
        }
    }
}

/// One harness the door publishes, with the models it offers.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CatalogHarness {
    /// The harness's id, such as `dsh`.
    pub id: String,
    /// The harness's label, for a person.
    pub label: String,
    /// Whether the door reports it able to run right now.
    pub available: bool,
    /// Whether it is a managed connection, which the engine prefers: an
    /// attached adapter has no event pump of its own.
    pub managed: bool,
    /// The models this harness publishes, each with its effort variants.
    pub models: Vec<CatalogModel>,
    /// The agents this harness publishes, as its own agent list reports them.
    ///
    /// A harness whose agent list could not be read keeps an empty list, and a
    /// step naming an agent there is refused rather than guessed at.
    pub agents: Vec<CatalogAgent>,
}

/// One model in the door's catalog.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CatalogModel {
    /// The model's key, which is what a step names.
    pub key: String,
    /// The reasoning efforts this model offers, in the door's order.
    pub variants: Vec<String>,
}

/// One agent a harness publishes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CatalogAgent {
    /// The agent's name, which is what a step's `agent` names.
    pub name: String,
    /// The harness's mode word: `primary`, `subagent` or `all`.
    pub mode: String,
    /// Whether the harness hides the agent from its own pickers.
    pub hidden: bool,
}

impl CatalogAgent {
    /// Whether this agent can run a flow step: it is visible and not
    /// subagent-only.
    pub fn selectable(&self) -> bool {
        !self.hidden && self.mode != "subagent"
    }
}

/// Parse the door's `harness metadata` and `models` answers into its catalog.
///
/// Every harness the door publishes is kept, in the door's order, with its
/// availability and connection; each catalog model is attached to the harness
/// its `harness` field names, and a harness with no catalog entry keeps an
/// empty `models`. A catalog entry that names no published harness, or has no
/// key, attaches to nothing.
///
/// The parser decides nothing about who may pick what: the editor offers the
/// enabled harnesses and dispatch may only select an available one, so those
/// filters live at the two callers instead of being baked into the shape.
fn parse_catalog(metadata: &Value, models: &Value) -> Result<Vec<CatalogHarness>> {
    let published = metadata
        .get("harnesses")
        .and_then(Value::as_array)
        .ok_or_else(|| {
            Error::Harness("`harness metadata` answered without a `harnesses` array".to_owned())
        })?;
    let catalog = models
        .get("catalog")
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or_default();

    let mut harnesses: Vec<CatalogHarness> = published
        .iter()
        .filter_map(|entry| {
            let id = entry.get("id").and_then(Value::as_str)?;
            Some(CatalogHarness {
                id: id.to_owned(),
                label: entry
                    .get("label")
                    .and_then(Value::as_str)
                    .unwrap_or(id)
                    .to_owned(),
                available: entry.get("available") == Some(&Value::Bool(true)),
                managed: entry.get("connection").and_then(Value::as_str) == Some("managed"),
                models: Vec::new(),
                agents: Vec::new(),
            })
        })
        .collect();

    for entry in catalog {
        let Some(key) = entry.get("key").and_then(Value::as_str) else {
            continue;
        };
        let published_as = entry.get("harness").and_then(Value::as_str);
        let Some(harness) = harnesses
            .iter_mut()
            .find(|harness| Some(harness.id.as_str()) == published_as)
        else {
            continue;
        };
        let variants = entry
            .get("variants")
            .and_then(Value::as_array)
            .map(|variants| {
                variants
                    .iter()
                    .filter_map(Value::as_str)
                    .map(str::to_owned)
                    .collect()
            })
            .unwrap_or_default();
        harness.models.push(CatalogModel {
            key: key.to_owned(),
            variants,
        });
    }
    Ok(harnesses)
}

/// Parse the door's `harness call agents` answer for one harness.
///
/// Every entry with a `name` is kept, in the door's order; a missing `mode`
/// reads as `all` and a missing `hidden` as false, the defaults the door's own
/// adapters use. A malformed answer is an empty list: the agents a harness
/// publishes are an answer, not a reason to fail a catalog read.
fn parse_agents(answer: &Value) -> Vec<CatalogAgent> {
    answer
        .get("agents")
        .and_then(Value::as_array)
        .map(|agents| {
            agents
                .iter()
                .filter_map(|entry| {
                    let name = entry.get("name").and_then(Value::as_str)?;
                    Some(CatalogAgent {
                        name: name.to_owned(),
                        mode: entry
                            .get("mode")
                            .and_then(Value::as_str)
                            .unwrap_or("all")
                            .to_owned(),
                        hidden: entry
                            .get("hidden")
                            .and_then(Value::as_bool)
                            .unwrap_or(false),
                    })
                })
                .collect()
        })
        .unwrap_or_default()
}

/// The ids `harness metadata` reports enabled.
fn enabled_ids(metadata: &Value) -> HashSet<&str> {
    metadata
        .get("harnesses")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter(|entry| entry.get("enabled") == Some(&Value::Bool(true)))
        .filter_map(|entry| entry.get("id").and_then(Value::as_str))
        .collect()
}

/// Read the door's live catalog: every enabled harness and its models.
///
/// The workflow editor offers these as choices, so a step's `harness`, `model`
/// and `effort` are picked from what the door actually publishes rather than
/// typed from memory. A door that is not running is an error the caller shows
/// as a note; the editor still works, with the fields left free. This is a
/// passive read: it never starts the runtime.
///
/// An enabled harness is offered whether or not it is available right now: a
/// person may pick it while its backend is stopped, and dispatch refuses the
/// pick at the step's turn with a message naming the step.
pub fn read_catalog() -> Result<Vec<CatalogHarness>> {
    let client = DoorClient::local()?;
    read_catalog_over(&client)
}

/// Read the catalog from the endpoint published in `agent_dir`.
///
/// This is the passive test seam for [`read_catalog`].
pub fn read_catalog_in(agent_dir: &Path) -> Result<Vec<CatalogHarness>> {
    let client = DoorClient::local_in(agent_dir)?;
    read_catalog_over(&client)
}

fn read_catalog_over(client: &DoorClient) -> Result<Vec<CatalogHarness>> {
    let metadata = client.request("harness", json!({"method": "metadata", "params": {}}))?;
    let models = client.request("models", json!({"refresh": false}))?;
    let enabled = enabled_ids(&metadata);
    let mut catalog: Vec<CatalogHarness> = parse_catalog(&metadata, &models)?
        .into_iter()
        .filter(|harness| enabled.contains(harness.id.as_str()))
        .collect();
    attach_agents(client, &mut catalog);
    Ok(catalog)
}

/// How many attempts an available harness with an empty agent list gets, and
/// how long to pause between them.
///
/// An OpenCode location can answer `/api/agent` with no agents on its first
/// call while the location's own discovery pass is still running; a short
/// pause and a second ask is enough for the list to arrive. A failed request
/// is not retried, so a harness that does not implement `agents` stays empty
/// after one call.
const AGENT_CATALOG_ATTEMPTS: usize = 3;
const AGENT_CATALOG_PAUSE: Duration = Duration::from_millis(100);

/// Read one harness's agents, retrying only an empty success.
fn agents_with_retry(
    attempt: &mut dyn FnMut() -> Result<Vec<CatalogAgent>>,
    pause: &mut dyn FnMut(),
) -> Vec<CatalogAgent> {
    for index in 0..AGENT_CATALOG_ATTEMPTS {
        match attempt() {
            Ok(agents) if !agents.is_empty() => return agents,
            Ok(_) if index + 1 < AGENT_CATALOG_ATTEMPTS => pause(),
            Ok(_) => return Vec::new(),
            Err(_) => return Vec::new(),
        }
    }
    Vec::new()
}

/// Read each harness's agents, best effort.
///
/// A harness whose agent list cannot be read keeps an empty list; a step
/// naming an agent there is refused rather than guessed at. The door's
/// `harness` method starts a managed harness on demand, the same as the
/// `models` request the catalog already makes.
fn attach_agents(client: &DoorClient, catalog: &mut [CatalogHarness]) {
    for harness in catalog {
        let id = harness.id.clone();
        let mut attempt = || {
            client
                .request(
                    "harness",
                    json!({"method": "agents", "params": {"harness": id}}),
                )
                .map(|answer| parse_agents(&answer))
        };
        let agents = if harness.available {
            agents_with_retry(&mut attempt, &mut || {
                std::thread::sleep(AGENT_CATALOG_PAUSE)
            })
        } else {
            attempt().unwrap_or_default()
        };
        harness.agents = agents;
    }
}

/// What one workflow step will run, resolved against the door's catalog.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Choice {
    /// The harness the step's session runs in.
    harness: String,
    /// The model the session asks for.
    model: String,
    /// The reasoning effort the session asks for, when the step names one.
    effort: Option<String>,
    /// The harness agent the session runs as, when the step names one.
    agent: Option<String>,
    /// Set when the step named this flow's agent, it was not available, and
    /// the session runs as the harness default instead.
    agent_fallback: Option<AgentFallback>,
}

/// A flow agent that was missing when its step was dispatched.
#[derive(Debug, Clone, PartialEq, Eq)]
struct AgentFallback {
    /// The agent the step asked for.
    requested: String,
    /// The short reason word written into the record.
    reason: String,
}

/// The order the engine prefers an available harness in: a managed connection
/// first (an attached adapter has no event pump through the door), then `dsh`,
/// then the id.
fn rank(harness: &CatalogHarness) -> (bool, bool, &str) {
    (!harness.managed, harness.id != "dsh", harness.id.as_str())
}

/// The available harnesses, in the engine's preference order.
fn preferred(catalog: &[CatalogHarness]) -> Vec<&CatalogHarness> {
    let mut available: Vec<&CatalogHarness> =
        catalog.iter().filter(|harness| harness.available).collect();
    available.sort_by(|left, right| rank(left).cmp(&rank(right)));
    available
}

/// A comma-separated list for an error a person reads, or `none` when empty.
fn listed(items: &[&str]) -> String {
    if items.is_empty() {
        "none".to_owned()
    } else {
        items.join(", ")
    }
}

/// Decide the harness, model and effort one step runs.
///
/// A pick is honoured exactly: a step that names `dsh` runs `dsh`, never the
/// better-ranked harness the engine would otherwise have taken, because the
/// session file and `run.md` must report what the workflow declared. Only an
/// available harness is selectable, a model must be one the chosen harness
/// publishes, and an effort must be one of the chosen model's variants. Every
/// refusal names the step and the value that did not match, so the person who
/// edited the workflow can fix the step instead of guessing what was run.
#[cfg(test)]
fn choose(catalog: &[CatalogHarness], step: &Step) -> Result<Choice> {
    choose_for(catalog, step, None)
}

/// Decide the harness, model, effort and agent one step runs, allowing a
/// missing flow agent to fall back to the harness default.
///
/// `flow_agent` names the agent this flow's policy owns. Only that name may
/// fall back: a manually named agent the harness does not publish stays
/// fail-closed, and a flow agent that is published runs as itself.
fn choose_for(catalog: &[CatalogHarness], step: &Step, flow_agent: Option<&str>) -> Result<Choice> {
    if catalog.is_empty() {
        return Err(Error::Harness(format!(
            "the door publishes no harness, so step `{}` cannot run; start warp-agent with a \
             harness enabled before the run",
            step.id
        )));
    }
    // An empty harness, model or effort is the engine's choice, not a name to
    // look up (ADR-0017). The graph reads them the same way when it validates.
    let harness = step.declared_harness();
    let model_name = step.declared_model();
    let effort_name = step.declared_effort();
    // The graph refuses this pair before a run begins; this function must not
    // guess which of the model's variants was meant when it is handed one.
    if effort_name.is_some() && model_name.is_none() {
        let effort = effort_name.unwrap_or_default();
        return Err(Error::Harness(format!(
            "step `{}` names the effort `{effort}` but no model; an effort is one of a model's \
             variants, so name the model it belongs to",
            step.id
        )));
    }

    let ranked = preferred(catalog);
    let chosen = match harness {
        Some(id) => {
            let harness = catalog
                .iter()
                .find(|harness| harness.id == id)
                .ok_or_else(|| {
                    let ids: Vec<&str> =
                        catalog.iter().map(|harness| harness.id.as_str()).collect();
                    Error::Harness(format!(
                        "step `{}` names the harness `{id}`, which the door does not publish; \
                         it publishes: {}",
                        step.id,
                        listed(&ids)
                    ))
                })?;
            if !harness.available {
                return Err(Error::Harness(format!(
                    "step `{}` names the harness `{id}`, which the door reports unavailable; \
                     make it ready in warp-agent or pick a harness the door offers",
                    step.id
                )));
            }
            harness
        }
        None => match model_name {
            Some(model) => ranked
                .iter()
                .copied()
                .find(|harness| harness.models.iter().any(|entry| entry.key == model))
                .ok_or_else(|| {
                    Error::Harness(format!(
                        "step `{}` names the model `{model}`, which no available harness \
                         publishes; pick a model from the door's catalog",
                        step.id
                    ))
                })?,
            None => ranked.first().copied().ok_or_else(|| {
                Error::Harness(format!(
                    "the door publishes no available harness, so step `{}` cannot run; make one \
                     ready in warp-agent before the run",
                    step.id
                ))
            })?,
        },
    };

    let model = match model_name {
        Some(key) => chosen
            .models
            .iter()
            .find(|entry| entry.key == key)
            .ok_or_else(|| {
                let keys: Vec<&str> = chosen
                    .models
                    .iter()
                    .map(|entry| entry.key.as_str())
                    .collect();
                Error::Harness(format!(
                    "step `{}` names the model `{key}`, which harness `{}` does not publish; \
                     it publishes: {}",
                    step.id,
                    chosen.id,
                    listed(&keys)
                ))
            })?,
        None => chosen.models.first().ok_or_else(|| {
            Error::Harness(format!(
                "step `{}` runs in harness `{}`, which publishes no model; pick a harness that \
                 publishes one",
                step.id, chosen.id
            ))
        })?,
    };

    let effort = match effort_name {
        Some(effort) => {
            if !model.variants.iter().any(|variant| variant == effort) {
                let variants: Vec<&str> = model.variants.iter().map(String::as_str).collect();
                return Err(Error::Harness(format!(
                    "step `{}` names the effort `{effort}`, which model `{}` does not offer; \
                     it offers: {}",
                    step.id,
                    model.key,
                    listed(&variants)
                )));
            }
            Some(effort.to_owned())
        }
        None => None,
    };

    // An agent is a name one harness publishes: honour it exactly or refuse
    // it, never substitute a different agent. A harness whose agent list
    // could not be read publishes none, so the step is refused rather than
    // run as someone else.
    let agent = match step.declared_agent() {
        Some(name) => {
            let selectable = chosen
                .agents
                .iter()
                .any(|agent| agent.selectable() && agent.name == name);
            if selectable {
                Some(name.to_owned())
            } else if flow_agent == Some(name) {
                return Ok(Choice {
                    harness: chosen.id.clone(),
                    model: model.key.clone(),
                    effort,
                    agent: None,
                    agent_fallback: Some(AgentFallback {
                        requested: name.to_owned(),
                        reason: crate::harness::AGENT_FALLBACK_NOT_INSTALLED.to_owned(),
                    }),
                });
            } else {
                let published: Vec<&str> = chosen
                    .agents
                    .iter()
                    .filter(|agent| agent.selectable())
                    .map(|agent| agent.name.as_str())
                    .collect();
                return Err(Error::Harness(format!(
                    "step `{}` names the agent `{name}`, which harness `{}` does not publish as \
                     a selectable agent; it publishes: {}",
                    step.id,
                    chosen.id,
                    listed(&published)
                )));
            }
        }
        None => None,
    };

    Ok(Choice {
        harness: chosen.id.clone(),
        model: model.key.clone(),
        effort,
        agent,
        agent_fallback: None,
    })
}

/// The [`Harness`] the app uses: one door session per workflow step.
#[derive(Debug)]
pub struct DoorHarness {
    client: DoorClient,
    timeouts: DoorTimeouts,
    /// The flow's agent policy, when a run attached one: a step naming that
    /// agent may install it on this machine and fall back to the harness
    /// default when it still is not available.
    flow_agent: Option<FlowAgentContext>,
    /// The agent chosen for the attempt currently in flight, so failure paths
    /// record what the session actually ran as (or that it ran as the default).
    chosen_agent: Mutex<Option<String>>,
}

/// The flow agent a door harness may install for a missing step.
#[derive(Debug, Clone)]
struct FlowAgentContext {
    policy: Policy,
    repo_root: PathBuf,
    env: MachineEnv,
}

/// Builds one [`DoorHarness`] per dispatched step, each on its own connection.
///
/// A run may have several steps in flight at once, and one door client cannot
/// serve two sessions: its event stream is a single queue, so two sessions on
/// one connection would each consume the other's frames. The factory therefore
/// opens a fresh connection per step, which is what the door's request/answer
/// framing is built for.
#[derive(Debug, Clone)]
pub struct DoorHarnessFactory {
    endpoint: DoorEndpoint,
    timeouts: DoorTimeouts,
    flow_agent: Option<FlowAgentContext>,
}

/// Where a [`DoorHarnessFactory`] connects: the published endpoint, or a fixed
/// one a probe hands it.
#[derive(Debug, Clone)]
enum DoorEndpoint {
    /// Read `~/.warp/agent`'s port and token at each connect.
    Local,
    /// Read an explicit endpoint directory without starting anything.
    LocalIn(PathBuf),
    /// Ensure the headless runtime through the shared helper, then connect.
    Ensure,
    /// Ensure at an explicit directory/registry with an explicit deadline.
    EnsureWithin {
        agent_dir: PathBuf,
        registry_file: PathBuf,
        timeout: Duration,
    },
    /// A fixed port and token.
    Fixed { port: u16, token: String },
}

impl DoorHarnessFactory {
    /// Connect passively to the endpoint warp-agent publishes under
    /// `~/.warp/agent`. Never starts the runtime.
    pub fn local() -> Self {
        Self {
            endpoint: DoorEndpoint::Local,
            timeouts: DoorTimeouts::default(),
            flow_agent: None,
        }
    }

    /// Connect passively to the endpoint directory `agent_dir`.
    pub fn local_in(agent_dir: &Path) -> Self {
        Self {
            endpoint: DoorEndpoint::LocalIn(agent_dir.to_path_buf()),
            timeouts: DoorTimeouts::default(),
            flow_agent: None,
        }
    }

    /// Run-dispatch factory: ensure a protocol-4 headless runtime is
    /// reachable, starting `warp-agent-cli serve` through the shared helper
    /// when needed, and never launching the GUI. Built lazily per dispatched
    /// harness step, so a run with no harness step starts nothing.
    pub fn ensure_started() -> Self {
        Self {
            endpoint: DoorEndpoint::Ensure,
            timeouts: DoorTimeouts::default(),
            flow_agent: None,
        }
    }

    /// The test seam for [`DoorHarnessFactory::ensure_started`] at an explicit
    /// endpoint directory, registry file and deadline.
    pub fn ensure_started_within(
        agent_dir: &Path,
        registry_file: &Path,
        timeout: Duration,
    ) -> Self {
        Self {
            endpoint: DoorEndpoint::EnsureWithin {
                agent_dir: agent_dir.to_path_buf(),
                registry_file: registry_file.to_path_buf(),
                timeout,
            },
            timeouts: DoorTimeouts::default(),
            flow_agent: None,
        }
    }

    /// Connect to a door at `127.0.0.1:port` with default timeouts.
    pub fn connect(port: u16, token: &str) -> Self {
        Self {
            endpoint: DoorEndpoint::Fixed {
                port,
                token: token.to_owned(),
            },
            timeouts: DoorTimeouts::default(),
            flow_agent: None,
        }
    }

    /// Attach the flow's agent policy and the machine paths the provisioner
    /// needs.
    ///
    /// A step naming this policy's agent that the harness does not publish is
    /// installed on this machine first when the agent is approved, then
    /// re-checked; if it still is not available, the step runs as the harness
    /// default and records the fallback.
    pub fn with_flow_agent(self, policy: Policy, repo_root: impl Into<PathBuf>) -> Self {
        self.with_flow_agent_in(policy, repo_root, MachineEnv::local())
    }

    /// The injectable form of [`DoorHarnessFactory::with_flow_agent`]: the same
    /// factory with explicit machine paths, so probes never touch the real
    /// OpenCode config or DSH profile.
    pub fn with_flow_agent_in(
        mut self,
        policy: Policy,
        repo_root: impl Into<PathBuf>,
        env: MachineEnv,
    ) -> Self {
        self.flow_agent = Some(FlowAgentContext {
            policy,
            repo_root: repo_root.into(),
            env,
        });
        self
    }
}

impl crate::harness::HarnessFactory for DoorHarnessFactory {
    type Harness = DoorHarness;

    fn build(&self) -> Result<DoorHarness> {
        let client = match &self.endpoint {
            DoorEndpoint::Local => DoorClient::local()?,
            DoorEndpoint::LocalIn(agent_dir) => DoorClient::local_in(agent_dir)?,
            DoorEndpoint::Ensure => DoorClient::ensure_started()?,
            DoorEndpoint::EnsureWithin {
                agent_dir,
                registry_file,
                timeout,
            } => DoorClient::ensure_started_within(agent_dir, registry_file, *timeout)?,
            DoorEndpoint::Fixed { port, token } => DoorClient::connect(*port, token)?,
        };
        Ok(DoorHarness {
            client,
            timeouts: self.timeouts,
            flow_agent: self.flow_agent.clone(),
            chosen_agent: Mutex::new(None),
        })
    }
}

impl DoorHarness {
    /// Connect to the endpoint warp-agent publishes under `~/.warp/agent`.
    pub fn local() -> Result<Self> {
        Ok(Self::with_timeouts(
            DoorClient::local()?,
            DoorTimeouts::default(),
        ))
    }

    /// Connect to a door at `127.0.0.1:port` with default timeouts.
    pub fn connect(port: u16, token: &str) -> Result<Self> {
        Ok(Self::with_timeouts(
            DoorClient::connect(port, token)?,
            DoorTimeouts::default(),
        ))
    }

    /// Use an already connected client, with the given caps.
    pub fn with_timeouts(client: DoorClient, timeouts: DoorTimeouts) -> Self {
        Self {
            client,
            timeouts,
            flow_agent: None,
            chosen_agent: Mutex::new(None),
        }
    }

    /// The client, for callers that need the raw door (or its liveness).
    pub fn client(&self) -> &DoorClient {
        &self.client
    }

    /// Run one step as one harness session.
    fn run_step(&self, request: &StepRequest) -> Result<StepOutcome> {
        let directory = request.workdir.to_string_lossy().into_owned();
        let choice = self.choose_harness(&request.step, &directory)?;
        *lock_chosen_agent(self) = choice.agent.clone();
        let harness = choice.harness.as_str();
        let model = choice.model.as_str();

        // `harness start` is what attaches the event pump for a
        // workspace-scoped harness; it is a fast no-op for an already ready
        // managed one, and this client never opens a workspace instead.
        self.call("start", base_params(harness, &directory))?;

        // A step that declares disable_mcp asks Warp Agent to disconnect this
        // workspace's runtime MCP servers before the session exists, and turns
        // them back on when the step leaves (every early return included). A
        // door that cannot turn MCP off fails the step closed. A clean door
        // refusal (`ok: false`) rejected the switch up front and needs no
        // rollback; a transport, closed-socket or timeout error may have left
        // servers partially disconnected on the host, so it gets one
        // best-effort `mcp_set(true)` rollback. Neither creates a session.
        let _mcp_guard = if request.step.disable_mcp {
            if let Err(error) = self.call("mcp_set", mcp_set_params(harness, &directory, false)) {
                if mcp_disable_state_uncertain(&error) {
                    restore_mcp_servers(&self.client, harness, &directory);
                    return Err(error);
                }
                return Err(Error::McpDisableRefused {
                    reason: format!("`{harness}` refused `mcp_set` ({error})"),
                });
            }
            Some(McpRestoreGuard {
                client: &self.client,
                harness,
                directory: directory.clone(),
            })
        } else {
            None
        };

        // The create reply cannot carry a session id (`id` is the reserved
        // request id and the door drops payload keys with that name), so
        // subscribe to the harness before create and learn the id from the
        // push. Pushes are live only: a subscription made afterwards misses it.
        let create_subscription = unique_name("warp-flow-create");
        self.client.subscribe(&create_subscription, harness, None)?;
        // Drain anything the door pushed before the create so the wait below
        // sees this create's own updates rather than an older session's tail.
        while self.client.next_event(Duration::ZERO).is_some() {}

        let title = session_title(&request.step.id);
        let mut create = base_params(harness, &directory);
        insert(&mut create, "title", &title);
        insert(&mut create, "model", model);
        if let Some(agent) = &choice.agent {
            insert(&mut create, "agent", agent);
        }
        if let Err(error) = self.call("create", create) {
            // The run is already failing; drop the broad subscription on a
            // best-effort basis so it does not keep feeding this connection.
            let _ = self.client.unsubscribe(&create_subscription);
            return Err(error);
        }
        let session = match self.await_session(harness, &title) {
            Ok(session) => session,
            Err(error) => {
                let _ = self.client.unsubscribe(&create_subscription);
                // `harness create` itself was acknowledged, so the session may
                // exist even though its id never reached us: a transport loss
                // from here on is a failed attempt, not an unavailable door.
                return Err(session_error(error));
            }
        };
        observe_progress(request, &session, harness, "starting");

        if let Err(error) = self.client.unsubscribe(&create_subscription) {
            return self.fail_session(request, harness, &session, &directory, None, error);
        }
        let run_subscription = unique_name("warp-flow-run");
        if let Err(error) = self
            .client
            .subscribe(&run_subscription, harness, Some(&session))
        {
            return self.fail_session(request, harness, &session, &directory, None, error);
        }

        // A session that was just created may already have pushed its initial
        // `idle` or `error` status. Those predate the prompt and must not
        // finish this turn before the prompt's own answer arrives: after the
        // narrow subscription, discard everything queued before `send_prompt`.
        if let Err(error) = self.discard_pre_prompt_events() {
            return self.fail_session(
                request,
                harness,
                &session,
                &directory,
                Some(&run_subscription),
                error,
            );
        }

        // `ok` here is only the adapter's acceptance, not a finished turn;
        // completion is the `session-status` `idle` push below.
        if let Err(error) = self.call(
            "send_prompt",
            prompt_params(&choice, &session, &directory, &request.prompt),
        ) {
            return self.fail_session(
                request,
                harness,
                &session,
                &directory,
                Some(&run_subscription),
                error,
            );
        }

        observe_progress(request, &session, harness, "running");
        let status = match self.await_idle(harness, &session, &request.progress) {
            Ok(status) => status,
            Err(error) => {
                return self.fail_session(
                    request,
                    harness,
                    &session,
                    &directory,
                    Some(&run_subscription),
                    error,
                );
            }
        };
        match status {
            Status::Idle => {
                let text = match self.transcript_text(harness, &session, &directory) {
                    Ok(text) => text,
                    Err(error) => {
                        return self.fail_session(
                            request,
                            harness,
                            &session,
                            &directory,
                            Some(&run_subscription),
                            error,
                        );
                    }
                };
                self.leave_session(request, harness, &session, "done", &text);
                let _ = self.client.unsubscribe(&run_subscription);
                Ok(StepOutcome::Done {
                    wrote: Vec::new(),
                    text,
                })
            }
            Status::Failed(message) => {
                // A failed session must not keep spending its turn in the
                // background while the scheduler retries the step: stop it
                // best effort, then record the failure and drop the
                // subscription. The error itself is still the step's reason.
                let interrupt = json!({
                    "harness": harness,
                    "session": session,
                    "directory": directory,
                });
                let _ = self.call("interrupt", interrupt);
                let transcript = self.transcript_text(harness, &session, &directory);
                let recorded = match &transcript {
                    Ok(text) => text.clone(),
                    Err(error) => error.to_string(),
                };
                let reason = with_partial_text(message, transcript);
                self.leave_session(request, harness, &session, "failed", &recorded);
                let _ = self.client.unsubscribe(&run_subscription);
                Ok(StepOutcome::Blocked { reason })
            }
            Status::TimedOut(cap) => {
                let reason = match cap {
                    Timeout::Silence => format!(
                        "the session reported no progress for {:?}",
                        self.timeouts.idle
                    ),
                    Timeout::Turn => format!(
                        "the session did not report idle within the {:?} turn ceiling",
                        self.timeouts.turn
                    ),
                };
                // Read the tool before interrupting: the interrupt may clear
                // the part, and the repair needs the command that was hung.
                let running_tool = self
                    .last_running_tool(harness, &session, &directory)
                    .ok()
                    .flatten();
                let mut interrupted = reason;
                let interrupt = json!({
                    "harness": harness,
                    "session": session,
                    "directory": directory,
                });
                match self.call("interrupt", interrupt) {
                    Ok(_) => interrupted.push_str("; interrupted"),
                    Err(error) => {
                        interrupted.push_str(&format!("; interrupt failed: {error}"));
                    }
                }
                if let Some(tool) = running_tool {
                    interrupted.push_str(&format!("; last running tool: {tool}"));
                }
                let transcript = self.transcript_text(harness, &session, &directory);
                let recorded = match &transcript {
                    Ok(text) => text.clone(),
                    Err(error) => error.to_string(),
                };
                let reason = with_partial_text(interrupted, transcript);
                self.leave_session(request, harness, &session, "timed-out", &recorded);
                let _ = self.client.unsubscribe(&run_subscription);
                Ok(StepOutcome::Blocked { reason })
            }
        }
    }

    /// Discard pushes already queued before the prompt is sent.
    ///
    /// A pushed `subscribe-overflow` is not discarded: it says the stream we
    /// are about to wait on already lost events, so waiting would only run out
    /// the silence or turn ceiling.
    fn discard_pre_prompt_events(&self) -> Result<()> {
        loop {
            let Some(event) = self.client.next_event(Duration::ZERO) else {
                return Ok(());
            };
            if let Some(error) = overflow_error(&event) {
                return Err(error);
            }
        }
    }

    /// Record a failed post-create session and return its error.
    ///
    /// Once `harness create` has succeeded the session exists whether or not
    /// its work can be trusted: interrupt it best effort, leave a failed
    /// [`SessionRecord`] for the scheduler to write, and drop the session
    /// subscription before returning the error that becomes the attempt's
    /// repair.
    fn fail_session<T>(
        &self,
        request: &StepRequest,
        harness: &str,
        session: &str,
        directory: &str,
        subscription: Option<&str>,
        error: Error,
    ) -> Result<T> {
        observe_progress(request, session, harness, "failed");
        let error = session_error(error);
        let text = error.to_string();
        let interrupt = json!({
            "harness": harness,
            "session": session,
            "directory": directory,
        });
        let _ = self.call("interrupt", interrupt);
        self.leave_session(request, harness, session, "failed", &text);
        if let Some(subscription) = subscription {
            let _ = self.client.unsubscribe(subscription);
        }
        Err(error)
    }

    /// Leave the session's record on the request for the scheduler to write.
    ///
    /// The harness never writes `sessions/`: the engine is the issue folder's
    /// only writer, and this is the one value the door has that the engine
    /// cannot reconstruct.
    fn leave_session(
        &self,
        request: &StepRequest,
        harness: &str,
        session: &str,
        status: &str,
        text: &str,
    ) {
        observe_progress(request, session, harness, status);
        let agent = lock_chosen_agent(self).clone();
        let record = SessionRecord {
            harness: harness.to_owned(),
            session: session.to_owned(),
            status: status.to_owned(),
            text: text.to_owned(),
            agent,
        };
        if let Ok(mut slot) = request.session.lock() {
            *slot = Some(record);
        }
    }

    /// Resolve what the step will run, against the door's live catalog.
    ///
    /// The two requests are the ones [`read_catalog`] makes: `harness metadata`
    /// and the cached `models` (`refresh: false`). The decision itself is
    /// [`choose`], which is pure, so every rule about a named pick is tested
    /// without a door. A door that publishes no harness at all is an error
    /// saying so, rather than a session started nowhere.
    fn choose_harness(&self, step: &Step, directory: &str) -> Result<Choice> {
        let flow_agent = self
            .flow_agent
            .as_ref()
            .map(|context| context.policy.agent.as_str());
        let mut catalog = self.live_catalog()?;
        // A managed harness such as dsh is published enabled but stopped on a
        // fresh warp-agent: the shared server starts on demand. The door's
        // `harness start` is that demand, so a step naming such a harness asks
        // for exactly that harness and re-reads the catalog once. Only one
        // the door still reports unavailable after that blocks the step
        // (ADR-0017); no other harness is substituted.
        if let Some(id) = step.declared_harness()
            && catalog
                .iter()
                .any(|harness| harness.id == id && !harness.available)
        {
            let _ = self.call("start", base_params(id, directory));
            catalog = self.live_catalog()?;
        }
        let first = choose_for(&catalog, step, flow_agent)?;
        if first.agent_fallback.is_none() {
            return Ok(first);
        }
        // The step names this flow's agent and the harness does not publish it:
        // install it on this machine when the person approved it, then let the
        // harness's live list decide. When it still is not there, the first
        // choice's fallback stands and the step runs as the harness default.
        let Some(context) = self.flow_agent.as_ref() else {
            return Ok(first);
        };
        if ensure_flow_agent(context) {
            let refreshed = self.live_catalog()?;
            return choose_for(&refreshed, step, Some(context.policy.agent.as_str()));
        }
        Ok(first)
    }

    /// The door's live harness catalog, without the editor's enabled filter:
    /// dispatch must also see a harness the door reports disabled so the
    /// refusal can name it.
    fn live_catalog(&self) -> Result<Vec<CatalogHarness>> {
        let metadata = self
            .client
            .request("harness", json!({"method": "metadata", "params": {}}))?;
        let models = self.client.request("models", json!({"refresh": false}))?;
        let mut catalog = parse_catalog(&metadata, &models)?;
        attach_agents(&self.client, &mut catalog);
        Ok(catalog)
    }

    /// Wait for the push that names the session `harness create` just made.
    fn await_session(&self, harness: &str, title: &str) -> Result<String> {
        let deadline = Instant::now() + self.timeouts.session;
        loop {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if remaining.is_zero() {
                break;
            }
            let Some(event) = self.client.next_event(remaining) else {
                if self.client.is_closed() {
                    return Err(Error::Harness(format!(
                        "the door connection closed before the new session was named: {}",
                        self.client.closed_reason()
                    )));
                }
                break;
            };
            if let Some(error) = overflow_error(&event) {
                return Err(error);
            }
            if !event.is_harness_event() || event.harness() != Some(harness) {
                continue;
            }
            let Some(session) = event.session() else {
                continue;
            };
            // The title is unique to this create. A title-less frame for the
            // same new session can arrive before its `session-changed` push;
            // remembering that id as known would reject the titled push that
            // follows and time the step out.
            if event.title() == Some(title) {
                return Ok(session.to_owned());
            }
        }
        Err(Error::Harness(format!(
            "`harness create` was acknowledged but no push named the new session `{title}` within {:?}",
            self.timeouts.session
        )))
    }

    /// Wait until the session reports `idle`, an error arrives, or a budget
    /// expires.
    ///
    /// Two budgets, because a step is a working agent and not a request: the
    /// silence window resets on every frame the session pushes, and only the
    /// whole-turn ceiling is indifferent to progress. A session that streamed
    /// `part` snapshots for the whole window used to be killed at a fixed
    /// 90 s cap while it was still working; a session that says nothing gets
    /// interruptable after the silence window instead.
    ///
    /// Identical `session-status` frames are ignored: the backend broadcasts
    /// some statuses twice, and a duplicate `busy` is not progress. Other
    /// frames are snapshots that change, so they are not collected — keeping
    /// every one would grow without bound over a long turn.
    fn await_idle(
        &self,
        harness: &str,
        session: &str,
        progress: &Arc<Mutex<SessionProgress>>,
    ) -> Result<Status> {
        let started = Instant::now();
        let mut last_progress = started;
        let mut statuses: HashSet<String> = HashSet::new();
        loop {
            let now = Instant::now();
            if now.saturating_duration_since(started) >= self.timeouts.turn {
                return Ok(Status::TimedOut(Timeout::Turn));
            }
            let quiet = now.saturating_duration_since(last_progress);
            if quiet >= self.timeouts.idle {
                return Ok(Status::TimedOut(Timeout::Silence));
            }
            let wait = self.timeouts.idle.saturating_sub(quiet).min(
                self.timeouts
                    .turn
                    .saturating_sub(now.saturating_duration_since(started)),
            );
            let Some(event) = self.client.next_event(wait) else {
                if self.client.is_closed() {
                    return Err(Error::Harness(format!(
                        "the door connection closed while waiting for session `{session}`: {}",
                        self.client.closed_reason()
                    )));
                }
                continue;
            };
            if let Some(error) = overflow_error(&event) {
                return Err(error);
            }
            if !event.is_harness_event()
                || event.harness() != Some(harness)
                || event.session() != Some(session)
            {
                continue;
            }
            match event.kind() {
                Some("session-status") => {
                    if !statuses.insert(fingerprint(&event)) {
                        continue;
                    }
                    last_progress = Instant::now();
                    match event.state() {
                        Some("idle") => {
                            observe(progress, Some(session), harness, "idle");
                            return Ok(Status::Idle);
                        }
                        Some("error") => {
                            observe(progress, Some(session), harness, "error");
                            return Ok(Status::Failed(format!(
                                "the harness reported session status `error`{}",
                                message_suffix(&event)
                            )));
                        }
                        Some(state) => observe(progress, Some(session), harness, state),
                        None => observe(progress, Some(session), harness, "busy"),
                    }
                }
                Some("error") => {
                    observe(progress, Some(session), harness, "error");
                    return Ok(Status::Failed(format!(
                        "the harness reported an error{}",
                        message_suffix(&event)
                    )));
                }
                kind => {
                    // A part snapshot, a message or a tool frame: the session
                    // is alive, whatever the clock says. The state word names
                    // the frame kind so a stuck run's last known state is
                    // concrete instead of a bare "running".
                    last_progress = Instant::now();
                    observe(
                        progress,
                        Some(session),
                        harness,
                        &match kind {
                            Some("tool") => "running a tool".to_owned(),
                            Some("part") | Some("message") => "working".to_owned(),
                            Some(other) => other.to_owned(),
                            None => "working".to_owned(),
                        },
                    );
                }
            }
        }
    }

    /// Fetch the transcript and return the last assistant message's text.
    ///
    /// The transcript is authoritative: the user `part` stream repeats the
    /// prompt, and `part` frames in the event stream are full snapshots of one
    /// part, not deltas. Parts of one transcript message are distinct content,
    /// so they are joined in order.
    fn transcript_text(&self, harness: &str, session: &str, directory: &str) -> Result<String> {
        let answer = self.call(
            "transcript",
            json!({"harness": harness, "session": session, "directory": directory}),
        )?;
        let messages = answer
            .get("messages")
            .and_then(Value::as_array)
            .ok_or_else(|| {
                Error::Harness(
                    "`harness transcript` answered without a `messages` array".to_owned(),
                )
            })?;
        let Some(message) = messages
            .iter()
            .rev()
            .find(|entry| message_role(entry) == Some("assistant"))
        else {
            return Ok(String::new());
        };
        let mut text = String::new();
        let Some(parts) = message.get("parts").and_then(Value::as_array) else {
            return Ok(text);
        };
        for part in parts {
            let Some(payload) = part.get("payload") else {
                continue;
            };
            if payload.get("kind").and_then(Value::as_str) == Some("text")
                && let Some(chunk) = payload.get("text").and_then(Value::as_str)
            {
                text.push_str(chunk);
            }
        }
        Ok(text)
    }

    /// The tool a timed-out session was still running, if the transcript
    /// names one.
    ///
    /// The latest assistant message carries the tool part while a command is
    /// in flight. Naming it in the repair is what tells the next attempt what
    /// hung instead of leaving it to run the same command blind.
    fn last_running_tool(
        &self,
        harness: &str,
        session: &str,
        directory: &str,
    ) -> Result<Option<String>> {
        let answer = self.call(
            "transcript",
            json!({"harness": harness, "session": session, "directory": directory}),
        )?;
        let messages = answer
            .get("messages")
            .and_then(Value::as_array)
            .ok_or_else(|| {
                Error::Harness(
                    "`harness transcript` answered without a `messages` array".to_owned(),
                )
            })?;
        let Some(message) = messages
            .iter()
            .rev()
            .find(|entry| message_role(entry) == Some("assistant"))
        else {
            return Ok(None);
        };
        let Some(parts) = message.get("parts").and_then(Value::as_array) else {
            return Ok(None);
        };
        for part in parts.iter().rev() {
            let Some(payload) = part.get("payload") else {
                continue;
            };
            if payload.get("kind").and_then(Value::as_str) != Some("tool") {
                continue;
            }
            let running = payload
                .get("state")
                .and_then(|state| state.get("kind"))
                .and_then(Value::as_str)
                .is_some_and(|kind| kind == "running" || kind == "pending");
            if running {
                return Ok(Some(running_tool_label(payload)));
            }
        }
        Ok(None)
    }

    /// One `harness` method call.
    fn call(&self, method: &str, params: Value) -> Result<Value> {
        self.client
            .request("harness", json!({"method": method, "params": params}))
    }
}

/// Record the live session state on the request's progress slot.
fn observe_progress(request: &StepRequest, session: &str, harness: &str, status: &str) {
    observe(&request.progress, Some(session), harness, status);
}

/// Update one progress slot; a poisoned lock is ignored the way the session
/// slot is: a failed diagnostic write never fails a step.
fn observe(
    progress: &Arc<Mutex<SessionProgress>>,
    session: Option<&str>,
    harness: &str,
    status: &str,
) {
    if let Ok(mut progress) = progress.lock() {
        let session = session
            .filter(|session| !session.is_empty())
            .map(str::to_owned)
            .unwrap_or_else(|| progress.session.clone());
        progress.observe(&session, harness, status);
    }
}

/// Install the flow's agent on this machine after the person approved it.
///
/// Best effort by design: a plan or apply failure leaves the harness's own
/// agent list as the authority, and the step falls back to its default agent
/// with the warning recorded. Returns whether an install ran successfully, so
/// the caller knows to re-read the live catalog.
fn ensure_flow_agent(context: &FlowAgentContext) -> bool {
    if !materialize::is_approved(&context.env, &context.policy.agent) {
        return false;
    }
    let Ok(plan) = materialize::plan(&context.policy, &context.repo_root, &context.env) else {
        return false;
    };
    materialize::apply(&plan, &context.env, &mut SystemRunner).is_ok()
}

/// The agent chosen for the attempt in flight.
fn lock_chosen_agent(harness: &DoorHarness) -> MutexGuard<'_, Option<String>> {
    harness
        .chosen_agent
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

impl Harness for DoorHarness {
    fn run(&mut self, request: &StepRequest) -> Result<StepOutcome> {
        self.run_step(request)
    }
}

/// How an idle wait ended.
enum Status {
    /// The session reported `idle`.
    Idle,
    /// The harness reported an error instead of finishing.
    Failed(String),
    /// A cap expired while the session had not finished.
    TimedOut(Timeout),
}

/// Which budget a [`Status::TimedOut`] expired.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Timeout {
    /// No push at all for the silence window: the session is hung.
    Silence,
    /// The whole-turn ceiling expired: the session is still working, but the
    /// step has taken as long as it may.
    Turn,
}

/// The reader thread: route answers by id and pushes onto the event channel.
fn reader_loop(
    stream: TcpStream,
    pending: Pending,
    events: Sender<Event>,
    closed: Arc<AtomicBool>,
    failure: Failure,
) {
    let mut reader = BufReader::new(stream);
    let mut line = String::new();
    loop {
        line.clear();
        match reader.read_line(&mut line) {
            Ok(0) => {
                set_failure(&failure, "the door closed the connection");
                break;
            }
            Ok(_) => {
                let text = line.trim();
                if text.is_empty() {
                    continue;
                }
                match serde_json::from_str::<Value>(text) {
                    Ok(frame) => route(frame, &pending, &events),
                    Err(error) => {
                        set_failure(
                            &failure,
                            &format!("the door sent a frame that is not JSON: {error}"),
                        );
                        break;
                    }
                }
            }
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            Err(error) => {
                set_failure(&failure, &format!("reading from the door failed: {error}"));
                break;
            }
        }
    }
    // Set `closed` and drop the waiting senders under the pending lock, so a
    // request that registers at the same time cannot be missed: it sees
    // `closed`, or its sender is cleared here and it wakes with `Disconnected`.
    // Both beat leaving it to the 60 s deadline.
    {
        let mut pending = lock(&pending);
        closed.store(true, Ordering::SeqCst);
        pending.clear();
    }
}

/// Route one parsed frame: pushes to the event channel, answers to their id.
fn route(frame: Value, pending: &Pending, events: &Sender<Event>) {
    if frame.get("event").is_some() {
        let _ = events.send(Event::new(frame));
        return;
    }
    let Some(id) = frame.get("id").and_then(Value::as_u64) else {
        return;
    };
    let sender = lock(pending).remove(&id);
    if let Some(sender) = sender {
        let _ = sender.send(frame);
    }
}

/// Record why the reader stopped, keeping the first reason.
fn set_failure(failure: &Failure, reason: &str) {
    let mut slot = lock(failure);
    if slot.is_none() {
        *slot = Some(reason.to_owned());
    }
}

/// Ping the authenticated door and require protocol 4 from `warp-agent`.
fn verify_protocol(stream: &mut TcpStream) -> std::result::Result<(), AttemptFailure> {
    let ping = kit_door::request_frame(HANDSHAKE_PING_ID, kit_door::cmd::PING, json!({}));
    let mut raw = serde_json::to_vec(&ping).map_err(|error| {
        AttemptFailure::Internal(Error::Harness(format!(
            "encoding the door ping failed: {error}"
        )))
    })?;
    raw.push(b'\n');
    stream
        .write_all(&raw)
        .and_then(|()| stream.flush())
        .map_err(|error| AttemptFailure::Retry(format!("sending the door ping failed: {error}")))?;
    for _ in 0..HANDSHAKE_SKIP_LIMIT {
        let line = read_limited_line(stream).map_err(|error| {
            AttemptFailure::Retry(format!("reading the door ping answer failed: {error}"))
        })?;
        let frame: Value = serde_json::from_str(&line)
            .map_err(|_| AttemptFailure::Rejected(unknown_owner("its answer is not JSON")))?;
        if frame.get("event").is_some() {
            continue;
        }
        if frame.get("id").and_then(Value::as_u64) != Some(HANDSHAKE_PING_ID) {
            continue;
        }
        if frame.get("ok") != Some(&Value::Bool(true)) {
            return Err(AttemptFailure::Rejected(unknown_owner(
                "it refused the protocol ping",
            )));
        }
        let version = frame
            .get("version")
            .and_then(Value::as_u64)
            .and_then(|version| u32::try_from(version).ok());
        let app = frame.get("app").and_then(Value::as_str);
        if version == Some(kit_door::PROTOCOL) && app == Some(DOOR_APP) {
            return Ok(());
        }
        return Err(AttemptFailure::Rejected(protocol_rejection(version, app)));
    }
    Err(AttemptFailure::Rejected(unknown_owner(
        "no ping answer identified the door",
    )))
}

/// The reason a live door is not a current `warp-agent` host.
fn protocol_rejection(version: Option<u32>, app: Option<&str>) -> String {
    match version {
        Some(version) if version != kit_door::PROTOCOL => {
            if version < kit_door::PROTOCOL {
                format!(
                    "an old Warp Agent door speaks protocol {version}; this client requires \
                     protocol {}; close it, then restart or update Warp Agent",
                    kit_door::PROTOCOL
                )
            } else {
                format!(
                    "the Warp Agent door speaks protocol {version}; this client requires protocol \
                     {}; close it, then update warp-flow and Warp Agent",
                    kit_door::PROTOCOL
                )
            }
        }
        Some(_) => match app {
            Some(app) if app != DOOR_APP => format!(
                "an unknown process (`{app}`) owns the Warp Agent door; close it, then restart or \
                 update Warp Agent"
            ),
            _ => unknown_owner("its ping did not identify warp-agent"),
        },
        None => unknown_owner("its ping did not report a protocol version"),
    }
}

/// A live listener that is not a protocol-4 `warp-agent` host.
fn unknown_owner(detail: &str) -> String {
    format!(
        "an unknown process owns the Warp Agent door ({detail}); close it, then restart or \
         update Warp Agent"
    )
}

/// The line the door's welcome arrives on; small enough to read byte by byte
/// so no buffered bytes are lost when the reader thread takes the stream over.
fn read_limited_line(stream: &mut TcpStream) -> io::Result<String> {
    let mut bytes = Vec::new();
    let mut byte = [0_u8; 1];
    loop {
        match stream.read(&mut byte) {
            Ok(0) => {
                return Err(io::Error::new(
                    io::ErrorKind::UnexpectedEof,
                    "the door closed during the handshake",
                ));
            }
            Ok(_) => {
                if byte[0] == b'\n' {
                    break;
                }
                if byte[0] != b'\r' {
                    bytes.push(byte[0]);
                }
                if bytes.len() > MAX_WELCOME {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        "the door welcome is too long",
                    ));
                }
            }
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            Err(error) => return Err(error),
        }
    }
    String::from_utf8(bytes).map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))
}

/// Read one endpoint file, retrying until `deadline` while the publisher writes
/// it.
fn read_endpoint_value(path: &Path, deadline: Instant) -> Result<String> {
    loop {
        match fs::read(path) {
            Ok(bytes) => match String::from_utf8(bytes) {
                Ok(text) => {
                    let text = text.trim();
                    if !text.is_empty() {
                        return Ok(text.to_owned());
                    }
                }
                Err(_) => {
                    return Err(Error::DoorUnavailable(format!(
                        "the door endpoint file {} is not UTF-8",
                        path.display()
                    )));
                }
            },
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => {
                return Err(Error::DoorUnavailable(format!(
                    "the door endpoint file {} cannot be read: {error}",
                    path.display()
                )));
            }
        }
        if Instant::now() >= deadline {
            return Err(Error::DoorUnavailable(format!(
                "the door endpoint file {} is missing or empty",
                path.display()
            )));
        }
        thread::sleep(ENDPOINT_POLL);
    }
}

/// The `~/.warp/agent` endpoint directory for this user.
///
/// This mirrors `warpui_kit_platform::paths::app_dir("agent")`, which the
/// companion helper and the host it starts use: `USERPROFILE` first on Windows
/// and `HOME` first elsewhere. Using the kit's precedence keeps the spawned
/// host's publication and this client's read on the same directory. Unlike the
/// kit's `.` fallback, no usable variable is the explicit unavailable error.
fn published_agent_dir() -> Result<PathBuf> {
    published_agent_dir_from(
        cfg!(windows),
        std::env::var_os("HOME"),
        std::env::var_os("USERPROFILE"),
    )
}

fn published_agent_dir_from(
    windows: bool,
    home: Option<std::ffi::OsString>,
    userprofile: Option<std::ffi::OsString>,
) -> Result<PathBuf> {
    let candidates = if windows {
        [userprofile, home]
    } else {
        [home, userprofile]
    };
    let home = candidates
        .into_iter()
        .find_map(|value| value.filter(|value| !value.is_empty()).map(PathBuf::from))
        .ok_or_else(|| {
            Error::DoorUnavailable(
                "cannot find the door endpoint: neither HOME nor USERPROFILE is set".to_owned(),
            )
        })?;
    Ok(home.join(".warp").join("agent"))
}

/// The reason inside a [`Error::DoorUnavailable`], or the error's display.
fn door_reason(error: &Error) -> String {
    match error {
        Error::DoorUnavailable(reason) => reason.clone(),
        other => other.to_string(),
    }
}

/// The named error when a run-dispatch start runs out of its deadline.
fn start_timeout_error(budget: Duration, last_failure: Option<&str>) -> Error {
    match last_failure {
        Some(reason) => Error::DoorUnavailable(format!(
            "the Warp Agent runtime did not become reachable within {:.1} s: {reason}",
            budget.as_secs_f64()
        )),
        None => Error::DoorUnavailable(format!(
            "no protocol-4 Warp Agent door became reachable within {:.1} s",
            budget.as_secs_f64()
        )),
    }
}

/// Sleep briefly before another start-race attempt, never past `deadline`.
fn sleep_before_retry(deadline: Instant) {
    let remaining = deadline.saturating_duration_since(Instant::now());
    if !remaining.is_zero() {
        thread::sleep(ENSURE_RETRY_INTERVAL.min(remaining));
    }
}

/// Insert a string field into a params object.
fn insert(params: &mut Value, key: &str, value: &str) {
    if let Value::Object(map) = params {
        map.insert(key.to_owned(), Value::from(value));
    }
}

/// The params every `harness` method that starts or addresses a session needs.
fn base_params(harness: &str, directory: &str) -> Value {
    json!({"harness": harness, "directory": directory})
}

/// Params of Warp Agent's runtime MCP toggle for one workspace (`mcp_set`).
fn mcp_set_params(harness: &str, directory: &str, enabled: bool) -> Value {
    json!({"harness": harness, "directory": directory, "enabled": enabled})
}

/// Whether a failed `mcp_set(false)` leaves server-side state unknown.
///
/// An explicit refusal (`ok: false`, surfaced as `Error::Harness` with "the
/// door refused") means the host declined the operation, whereas a socket
/// close, write failure or unanswered-request timeout can follow a partial
/// disconnect on the host.
fn mcp_disable_state_uncertain(error: &Error) -> bool {
    match error {
        Error::DoorUnavailable(_) => true,
        Error::Harness(message) => message.contains("did not answer `harness`"),
        _ => false,
    }
}

/// Best-effort `mcp_set(true)` restore that never panics.
///
/// Tries the step's client first; when that fails and the connection is closed
/// (or closing after a socket write error), opens one fresh passive connection
/// to the same endpoint and retries once. Any failure warns visibly naming the
/// harness and directory whose MCP servers may still be disabled.
fn restore_mcp_servers(client: &DoorClient, harness: &str, directory: &str) {
    let call = |client: &DoorClient| {
        let params = mcp_set_params(harness, directory, true);
        client.request("harness", json!({"method": "mcp_set", "params": params}))
    };
    if let Err(first_error) = call(client) {
        let mut detail = first_error.to_string();
        if client.is_closed() || matches!(first_error, Error::DoorUnavailable(_)) {
            match client.reconnect_passive() {
                Ok(fresh) => match call(&fresh) {
                    Ok(_) => return,
                    Err(retry_error) => {
                        detail = format!("{detail}; fresh connection also failed: {retry_error}");
                    }
                },
                Err(connect_error) => {
                    detail = format!("{detail}; passive reconnect failed: {connect_error}");
                }
            }
        }
        eprintln!(
            "warp-flow: warning: could not re-enable MCP servers for harness `{harness}` in \
             `{directory}` after an MCP-off step; MCP servers may still be disabled: {detail}"
        );
    }
}

/// Restores a workspace's MCP servers when an MCP-off step leaves `run_step`,
/// whether it finished, blocked or returned an error partway through.
struct McpRestoreGuard<'a> {
    client: &'a DoorClient,
    harness: &'a str,
    directory: String,
}

impl Drop for McpRestoreGuard<'_> {
    fn drop(&mut self) {
        restore_mcp_servers(self.client, self.harness, &self.directory);
    }
}

/// The params of `harness send_prompt` for one step's choice.
///
/// The effort travels as the door's `variant`, which the `dsh` adapter applies
/// through `session/selectModel` before the turn starts. A step with no effort
/// sends no `variant`, so the model's own default stands.
fn prompt_params(choice: &Choice, session: &str, directory: &str, text: &str) -> Value {
    let mut params = base_params(&choice.harness, directory);
    insert(&mut params, "session", session);
    insert(&mut params, "text", text);
    insert(&mut params, "model", &choice.model);
    if let Some(effort) = &choice.effort {
        insert(&mut params, "variant", effort);
    }
    // The door fills a missing `agent` with the app's default agent
    // (`build`), and the v2 adapter switches the session to the prompt's
    // agent, so a read-only review must name its agent on the prompt too.
    if let Some(agent) = &choice.agent {
        insert(&mut params, "agent", agent);
    }
    params
}

/// A title unique enough to identify the session on a busy harness.
fn session_title(step: &str) -> String {
    let token = unique_token();
    format!("warp-flow {step} {token}")
}

/// A name unique within the process and across runs.
fn unique_name(prefix: &str) -> String {
    let token = unique_token();
    format!("{prefix}-{token}")
}

/// Process id, wall time and a counter, so two runs in one process differ.
fn unique_token() -> String {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let millis = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis();
    let ordinal = NEXT.fetch_add(1, Ordering::Relaxed);
    format!("{}-{millis}-{ordinal}", std::process::id())
}

/// A dedupe key that ignores the `subscription` field: two subscriptions may
/// deliver the same event, and the backend itself broadcasts some statuses
/// twice with a byte-identical body.
fn fingerprint(event: &Event) -> String {
    json!({
        "harness": event.harness(),
        "session": event.session(),
        "type": event.kind(),
        "data": event.data(),
    })
    .to_string()
}

/// A post-create transport failure stays a failed attempt.
///
/// The door being unavailable before a session is created is a wait (ADR-0011);
/// once the session exists, losing its connection or stream means the session's
/// work cannot be trusted and its attempt fails with a repair.
fn session_error(error: Error) -> Error {
    match error {
        Error::DoorUnavailable(reason) => Error::Harness(reason),
        other => other,
    }
}

/// The error a `subscribe-overflow` push carries, if the event is one.
///
/// The door emits this when its broadcast stream lagged and events for the
/// subscription were lost. Waiting for an `idle` that may already have been
/// dropped would waste the whole silence or turn ceiling, so the step fails
/// quickly with a repair naming the lost stream.
fn overflow_error(event: &Event) -> Option<Error> {
    if event.name() != Some("subscribe-overflow") {
        return None;
    }
    let detail = event
        .frame()
        .get("error")
        .and_then(Value::as_str)
        .unwrap_or("the door did not say why");
    Some(Error::Harness(format!(
        "the door reported `subscribe-overflow` and the session event stream was lost: {detail}"
    )))
}

/// The `data.message` of an error event, as `: message` or empty.
fn message_suffix(event: &Event) -> String {
    let message = event
        .data()
        .and_then(|data| data.get("message"))
        .and_then(Value::as_str)
        .unwrap_or_default();
    if message.is_empty() {
        String::new()
    } else {
        format!(": {message}")
    }
}

/// Append a bounded excerpt of the partial transcript, if there is one.
fn with_partial_text(reason: String, transcript: Result<String>) -> String {
    let mut reason = reason;
    match transcript {
        Ok(text) => {
            let text = text.trim();
            if !text.is_empty() {
                let excerpt: String = text.chars().take(REASON_TEXT_LIMIT).collect();
                reason.push_str(&format!("; partial transcript: {excerpt}"));
                if text.chars().count() > REASON_TEXT_LIMIT {
                    reason.push_str("...");
                }
            }
        }
        Err(error) => reason.push_str(&format!("; transcript unavailable: {error}")),
    }
    reason
}

/// A tool part as the repair names it: the tool and, for a shell, its command.
fn running_tool_label(payload: &Value) -> String {
    let name = payload
        .get("name")
        .and_then(Value::as_str)
        .unwrap_or("tool");
    match payload
        .get("input")
        .and_then(|input| input.get("command"))
        .and_then(Value::as_str)
    {
        Some(command) => format!("`{name}` `{}`", one_line(command, 300)),
        None => format!("`{name}`"),
    }
}

/// Collapse whitespace and cap a reason excerpt at `limit` characters.
fn one_line(text: &str, limit: usize) -> String {
    let mut line = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if line.chars().count() > limit {
        line = line.chars().take(limit).collect();
        line.push('…');
    }
    line
}

/// The role of one transcript entry.
fn message_role(entry: &Value) -> Option<&str> {
    entry.get("message")?.get("role")?.as_str()
}

/// Lock a mutex, recovering the data if another thread panicked while holding
/// it. The engine must not take the process down because a peer thread died.
fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::graph::StepKind;

    /// The two answers the fake door sends, in the door's own shape.
    fn metadata() -> Value {
        json!({
            "harnesses": [
                {
                    "id": "opencode-v2",
                    "label": "opencode v2",
                    "connection": "attached",
                    "enabled": true,
                    "available": true,
                },
                {
                    "id": "dsh",
                    "label": "DeepSeek (dsh)",
                    "connection": "managed",
                    "enabled": true,
                    "available": true,
                },
                {
                    "id": "cold",
                    "label": "cold managed",
                    "connection": "managed",
                    "enabled": true,
                    "available": false,
                },
                {
                    "id": "quiet",
                    "label": "quiet",
                    "connection": "attached",
                    "enabled": true,
                    "available": true,
                },
            ]
        })
    }

    fn models() -> Value {
        json!({
            "catalog": [
                {
                    "key": "opencode-v2/free-model",
                    "harness": "opencode-v2",
                    "variants": [],
                },
                {
                    "key": "opencode-go/deepseek-v4.1-flash",
                    "harness": "dsh",
                    "variants": ["low", "high", "max"],
                },
            ]
        })
    }

    /// The parsed fixture, for a decision that needs no door.
    fn catalog() -> Vec<CatalogHarness> {
        vec![
            CatalogHarness {
                id: "opencode-v2".to_owned(),
                label: "opencode v2".to_owned(),
                available: true,
                managed: false,
                models: vec![CatalogModel {
                    key: "opencode-v2/free-model".to_owned(),
                    variants: Vec::new(),
                }],
                agents: vec![
                    agent("build", "primary", false),
                    agent("plan", "primary", false),
                    agent("general", "all", false),
                ],
            },
            CatalogHarness {
                id: "dsh".to_owned(),
                label: "DeepSeek (dsh)".to_owned(),
                available: true,
                managed: true,
                models: vec![CatalogModel {
                    key: "opencode-go/deepseek-v4.1-flash".to_owned(),
                    variants: vec!["low".to_owned(), "high".to_owned(), "max".to_owned()],
                }],
                agents: vec![
                    agent("standard", "primary", false),
                    agent("chat", "all", false),
                    agent("secret", "primary", true),
                    agent("sub", "subagent", false),
                ],
            },
            CatalogHarness {
                id: "cold".to_owned(),
                label: "cold managed".to_owned(),
                available: false,
                managed: true,
                models: vec![CatalogModel {
                    key: "cold/model".to_owned(),
                    variants: Vec::new(),
                }],
                agents: Vec::new(),
            },
            CatalogHarness {
                id: "quiet".to_owned(),
                label: "quiet".to_owned(),
                available: true,
                managed: false,
                models: Vec::new(),
                agents: Vec::new(),
            },
        ]
    }

    fn agent(name: &str, mode: &str, hidden: bool) -> CatalogAgent {
        CatalogAgent {
            name: name.to_owned(),
            mode: mode.to_owned(),
            hidden,
        }
    }

    /// A harness step, with nothing picked.
    fn step(id: &str) -> Step {
        Step {
            id: id.to_owned(),
            kind: StepKind::Harness,
            enabled: true,
            skill: Some("code".to_owned()),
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
        }
    }

    /// A harness step that names some of a harness, model and effort.
    fn picked(harness: Option<&str>, model: Option<&str>, effort: Option<&str>) -> Step {
        let mut step = step("code");
        step.harness = harness.map(str::to_owned);
        step.model = model.map(str::to_owned);
        step.effort = effort.map(str::to_owned);
        step
    }

    #[test]
    fn parse_catalog_reads_every_harness_in_order_and_attaches_its_models() {
        let catalog = parse_catalog(&metadata(), &models()).expect("the two answers parse");
        let ids: Vec<&str> = catalog.iter().map(|harness| harness.id.as_str()).collect();
        assert_eq!(
            ids,
            ["opencode-v2", "dsh", "cold", "quiet"],
            "the door's order is kept"
        );
        assert_eq!(catalog[1].label, "DeepSeek (dsh)");
        assert!(
            catalog[0].available && !catalog[0].managed,
            "an attached harness that is ready is available and not managed"
        );
        assert!(catalog[1].managed, "a managed connection is marked");
        assert!(
            !catalog[2].available,
            "a harness the door reports unavailable keeps that flag"
        );
        assert_eq!(catalog[0].models.len(), 1);
        assert_eq!(catalog[0].models[0].key, "opencode-v2/free-model");
        assert!(catalog[0].models[0].variants.is_empty());
        assert_eq!(catalog[1].models.len(), 1);
        assert_eq!(catalog[1].models[0].variants, vec!["low", "high", "max"]);
        assert!(
            catalog[2].models.is_empty() && catalog[3].models.is_empty(),
            "a harness with no catalog entry keeps an empty list"
        );
    }

    #[test]
    fn parse_catalog_refuses_an_answer_without_harnesses() {
        let error = parse_catalog(&json!({"harnesses": null}), &json!({"catalog": []}))
            .expect_err("an answer without the array is refused");
        assert!(error.to_string().contains("`harnesses`"), "{error}");
    }

    #[test]
    fn a_step_with_no_pick_takes_the_preferred_harness_and_its_first_model_with_no_effort() {
        let choice = choose(&catalog(), &step("code")).expect("an available harness is picked");
        assert_eq!(
            choice.harness, "dsh",
            "a managed harness outranks an attached one"
        );
        assert_eq!(
            choice.model, "opencode-go/deepseek-v4.1-flash",
            "the harness's first model is used"
        );
        assert!(
            choice.effort.is_none(),
            "an unpicked effort leaves the model's default"
        );
    }

    #[test]
    fn empty_harness_model_and_effort_read_as_unset() {
        for (harness, model, effort) in [
            (Some(""), Some(""), Some("")),
            (Some("   "), Some(" "), Some("\t")),
        ] {
            let choice = choose(&catalog(), &picked(harness, model, effort))
                .expect("empty picks delegate to the engine");
            assert_eq!(choice.harness, "dsh");
            assert_eq!(choice.model, "opencode-go/deepseek-v4.1-flash");
            assert!(
                choice.effort.is_none(),
                "an empty effort leaves the model's default"
            );
        }
    }

    #[test]
    fn an_empty_harness_lets_a_named_model_choose_it() {
        let choice = choose(
            &catalog(),
            &picked(Some(""), Some("opencode-v2/free-model"), Some("")),
        )
        .expect("an empty harness is unset");
        assert_eq!(choice.harness, "opencode-v2");
        assert_eq!(choice.model, "opencode-v2/free-model");
    }

    #[test]
    fn an_empty_model_still_leaves_an_effort_without_a_model_refused() {
        let error = choose(&catalog(), &picked(Some(""), Some(""), Some("high")))
            .expect_err("an empty model is no model");
        let text = error.to_string();
        assert!(
            text.contains("step `code`") && text.contains("`high`"),
            "the refusal names the step and effort: {text}"
        );
        assert!(
            text.contains("no model"),
            "the refusal says what is missing: {text}"
        );
    }

    #[test]
    fn a_named_harness_is_honoured_over_a_better_ranked_one() {
        let choice = choose(&catalog(), &picked(Some("opencode-v2"), None, None))
            .expect("a published harness is honoured");
        assert_eq!(choice.harness, "opencode-v2");
        assert_eq!(choice.model, "opencode-v2/free-model");
    }

    #[test]
    fn an_unpublished_harness_is_refused_with_the_step_and_the_id() {
        let error = choose(&catalog(), &picked(Some("nowhere"), None, None))
            .expect_err("a harness the door does not publish is refused");
        let text = error.to_string();
        assert!(
            text.contains("step `code`"),
            "the refusal names the step: {text}"
        );
        assert!(
            text.contains("`nowhere`"),
            "the refusal names the id: {text}"
        );
        assert!(
            text.contains("opencode-v2, dsh, cold, quiet"),
            "the refusal lists the ids the door publishes: {text}"
        );
    }

    #[test]
    fn an_unavailable_harness_is_refused() {
        let error = choose(&catalog(), &picked(Some("cold"), None, None))
            .expect_err("a harness the door reports unavailable is refused");
        let text = error.to_string();
        assert!(
            text.contains("step `code`") && text.contains("`cold`"),
            "the refusal names the step and the id: {text}"
        );
        assert!(text.contains("unavailable"), "{text}");
    }

    #[test]
    fn a_model_the_chosen_harness_does_not_publish_is_refused_with_both_names() {
        let error = choose(
            &catalog(),
            &picked(Some("dsh"), Some("opencode-v2/free-model"), None),
        )
        .expect_err("a model belongs to its harness");
        let text = error.to_string();
        assert!(
            text.contains("step `code`") && text.contains("`opencode-v2/free-model`"),
            "the refusal names the step and the model: {text}"
        );
        assert!(
            text.contains("`dsh`"),
            "the refusal names the harness: {text}"
        );
        assert!(
            text.contains("opencode-go/deepseek-v4.1-flash"),
            "the refusal lists the keys its harness publishes: {text}"
        );
    }

    #[test]
    fn a_named_model_chooses_the_harness_that_publishes_it() {
        let choice = choose(
            &catalog(),
            &picked(None, Some("opencode-v2/free-model"), None),
        )
        .expect("the harness publishing the model is chosen");
        assert_eq!(
            choice.harness, "opencode-v2",
            "the publishing harness wins over the preferred one"
        );
        assert_eq!(choice.model, "opencode-v2/free-model");
    }

    #[test]
    fn a_named_model_no_available_harness_publishes_is_refused() {
        let error = choose(&catalog(), &picked(None, Some("cold/model"), None))
            .expect_err("an unavailable harness does not make its model selectable");
        let text = error.to_string();
        assert!(
            text.contains("step `code`") && text.contains("`cold/model`"),
            "the refusal names the step and the model: {text}"
        );
    }

    #[test]
    fn an_effort_the_model_does_not_offer_is_refused() {
        let error = choose(
            &catalog(),
            &picked(
                Some("dsh"),
                Some("opencode-go/deepseek-v4.1-flash"),
                Some("medium"),
            ),
        )
        .expect_err("an effort is one of the model's variants");
        let text = error.to_string();
        assert!(text.contains("`medium`"), "{text}");
        assert!(
            text.contains("low, high, max"),
            "the refusal lists the variants the model offers: {text}"
        );
    }

    #[test]
    fn an_effort_without_a_model_is_refused() {
        let error = choose(&catalog(), &picked(Some("dsh"), None, Some("high")))
            .expect_err("an effort without a model cannot be checked");
        let text = error.to_string();
        assert!(
            text.contains("`high`") && text.contains("no model"),
            "the refusal names the effort and says what is missing: {text}"
        );
    }

    #[test]
    fn a_harness_with_no_model_is_refused() {
        let error = choose(&catalog(), &picked(Some("quiet"), None, None))
            .expect_err("a harness with no model cannot run a session");
        let text = error.to_string();
        assert!(
            text.contains("step `code`") && text.contains("`quiet`"),
            "the refusal names the step and the harness: {text}"
        );
    }

    #[test]
    fn a_door_that_publishes_no_available_harness_is_refused() {
        let mut catalog = catalog();
        for harness in &mut catalog {
            harness.available = false;
        }
        let error = choose(&catalog, &step("code")).expect_err("nothing selectable is refused");
        assert!(error.to_string().contains("available"), "{error}");
    }

    #[test]
    fn a_door_that_publishes_no_harness_is_refused() {
        let error = choose(&[], &step("code")).expect_err("an empty door is refused");
        assert!(
            error.to_string().contains("publishes no harness"),
            "{error}"
        );
    }

    #[test]
    fn a_named_effort_is_carried_into_the_choice_and_the_prompts_variant() {
        let choice = choose(
            &catalog(),
            &picked(
                Some("dsh"),
                Some("opencode-go/deepseek-v4.1-flash"),
                Some("high"),
            ),
        )
        .expect("the effort is one of the model's variants");
        assert_eq!(choice.effort.as_deref(), Some("high"));
        let prompt = prompt_params(&choice, "ses_1", "/tmp/repo", "do it");
        assert_eq!(prompt["harness"], json!("dsh"));
        assert_eq!(prompt["model"], json!("opencode-go/deepseek-v4.1-flash"));
        assert_eq!(prompt["session"], json!("ses_1"));
        assert_eq!(prompt["text"], json!("do it"));
        assert_eq!(prompt["variant"], json!("high"));
    }

    #[test]
    fn a_prompt_for_a_step_with_no_effort_carries_no_variant() {
        let choice = choose(&catalog(), &step("code")).expect("the preferred harness is chosen");
        let prompt = prompt_params(&choice, "ses_1", "/tmp/repo", "do it");
        assert!(
            prompt.get("variant").is_none(),
            "the model's own default stands: {prompt}"
        );
    }

    #[test]
    fn a_partial_transcript_is_quoted_and_bounded() {
        let long = "x".repeat(REASON_TEXT_LIMIT + 10);
        let reason = with_partial_text("timed out".to_owned(), Ok(long));
        assert!(reason.contains("timed out"));
        assert!(reason.contains("partial transcript"));
        assert!(reason.ends_with("..."));
    }

    #[test]
    fn a_failed_transcript_is_reported_in_the_reason() {
        let reason = with_partial_text(
            "timed out".to_owned(),
            Err(Error::Harness("no answer".to_owned())),
        );
        assert!(reason.contains("transcript unavailable"));
        assert!(reason.contains("no answer"));
    }

    #[test]
    fn the_dedupe_key_ignores_the_subscription() {
        let first = Event::new(json!({
            "event": "harness-event",
            "harness": "dsh",
            "session": "s",
            "type": "session-status",
            "data": {"state": "busy"},
            "subscription": "one",
        }));
        let second = Event::new(json!({
            "event": "harness-event",
            "harness": "dsh",
            "session": "s",
            "type": "session-status",
            "data": {"state": "busy"},
            "subscription": "two",
        }));
        assert_eq!(fingerprint(&first), fingerprint(&second));
    }

    #[test]
    fn the_default_budgets_let_a_real_turn_finish() {
        let timeouts = DoorTimeouts::default();
        assert!(
            timeouts.idle >= Duration::from_secs(300),
            "the silence window must outlast one long model or tool call: {:?}",
            timeouts.idle
        );
        assert!(
            timeouts.idle > Duration::from_secs(600),
            "the silence window must outlast the harness shell tool's 600 s timeout: {:?}",
            timeouts.idle
        );
        assert!(
            timeouts.turn >= Duration::from_secs(1800),
            "a whole turn may not be killed at an analysis-sized cap: {:?}",
            timeouts.turn
        );
        assert!(
            timeouts.turn > timeouts.idle,
            "the ceiling is the larger budget: {timeouts:?}"
        );
    }

    #[test]
    fn the_endpoint_home_follows_the_kits_platform_precedence() {
        use std::ffi::OsString;

        // The kit's paths::home() reads USERPROFILE first on Windows and HOME
        // first elsewhere; the door endpoint directory must use the same order
        // so the host the kit spawns publishes where this client reads.
        let home = OsString::from("/home/engine");
        let profile = OsString::from("/profile/engine");
        let home_path = PathBuf::from("/home/engine");
        let profile_path = PathBuf::from("/profile/engine");
        let agent = |root: &Path| root.join(".warp").join("agent");
        assert_eq!(
            published_agent_dir_from(false, Some(home.clone()), Some(profile.clone()))
                .expect("posix home"),
            agent(&home_path)
        );
        assert_eq!(
            published_agent_dir_from(true, Some(home.clone()), Some(profile.clone()))
                .expect("windows profile"),
            agent(&profile_path)
        );
        assert_eq!(
            published_agent_dir_from(true, Some(home.clone()), None)
                .expect("windows HOME fallback"),
            agent(&home_path)
        );
        assert_eq!(
            published_agent_dir_from(false, None, Some(profile.clone()))
                .expect("posix USERPROFILE fallback"),
            agent(&profile_path)
        );
        assert_eq!(
            published_agent_dir_from(false, Some(OsString::new()), Some(profile.clone()))
                .expect("empty HOME is skipped"),
            agent(&profile_path)
        );
        assert_eq!(
            published_agent_dir_from(true, Some(home), Some(OsString::new()))
                .expect("empty USERPROFILE is skipped"),
            agent(&home_path)
        );
        for windows in [false, true] {
            let error =
                published_agent_dir_from(windows, None, None).expect_err("neither variable is set");
            match error {
                Error::DoorUnavailable(reason) => assert!(
                    reason.contains("neither HOME nor USERPROFILE"),
                    "the neither-set error names both variables: {reason}"
                ),
                other => panic!("neither-set is typed DoorUnavailable: {other:?}"),
            }
        }
    }

    #[test]
    fn a_named_agent_reaches_create_and_prompt() {
        let mut review = step("review");
        review.skill = Some("review".to_owned());
        review.agent = Some("standard".to_owned());
        let choice = choose(&catalog(), &review).expect("chosen");
        assert_eq!(choice.agent.as_deref(), Some("standard"));
        let prompt = prompt_params(&choice, "ses_1", "/tmp/repo", "review it");
        assert_eq!(prompt["agent"], json!("standard"));

        let plain = choose(&catalog(), &step("code")).expect("chosen");
        assert_eq!(plain.agent, None);
        let prompt = prompt_params(&plain, "ses_1", "/tmp/repo", "do it");
        assert!(prompt.get("agent").is_none(), "no agent leaves the default");
    }

    #[test]
    fn a_declared_agent_is_trimmed_before_create_and_prompt() {
        let mut review = step("review");
        review.skill = Some("review".to_owned());
        review.agent = Some("  standard  ".to_owned());
        let choice = choose(&catalog(), &review).expect("chosen");
        assert_eq!(choice.agent.as_deref(), Some("standard"));
        let prompt = prompt_params(&choice, "ses_1", "/tmp/repo", "review it");
        assert_eq!(prompt["agent"], json!("standard"));
    }

    #[test]
    fn parse_agents_reads_names_modes_and_hidden() {
        let agents = parse_agents(&json!({
            "agents": [
                {"name": "build", "mode": "primary", "hidden": false},
                {"name": "general", "mode": "all"},
                {"name": "secret", "hidden": true},
                {"no_name": true},
            ]
        }));
        assert_eq!(
            agents,
            vec![
                agent("build", "primary", false),
                agent("general", "all", false),
                agent("secret", "all", true),
            ]
        );
        assert!(parse_agents(&json!({})).is_empty());
    }

    #[test]
    fn the_agents_read_retries_an_empty_success_but_not_a_failed_request() {
        let list = vec![agent("build", "primary", false)];
        let mut calls = 0;
        let mut pauses = 0;
        let agents = agents_with_retry(
            &mut || {
                calls += 1;
                if calls == 1 {
                    Ok(Vec::new())
                } else {
                    Ok(list.clone())
                }
            },
            &mut || pauses += 1,
        );
        assert_eq!(agents, list);
        assert_eq!((calls, pauses), (2, 1), "one pause after the empty answer");

        let mut calls = 0;
        let agents = agents_with_retry(
            &mut || {
                calls += 1;
                Ok(list.clone())
            },
            &mut || {},
        );
        assert_eq!(agents, list);
        assert_eq!(calls, 1, "a named list is not asked for twice");

        let mut calls = 0;
        let mut pauses = 0;
        let agents = agents_with_retry(
            &mut || {
                calls += 1;
                Ok(Vec::new())
            },
            &mut || pauses += 1,
        );
        assert!(agents.is_empty());
        assert_eq!(
            (calls, pauses),
            (AGENT_CATALOG_ATTEMPTS, AGENT_CATALOG_ATTEMPTS - 1)
        );

        let mut calls = 0;
        let mut pauses = 0;
        let agents = agents_with_retry(
            &mut || {
                calls += 1;
                Err(Error::Flow("harness does not publish agents".to_owned()))
            },
            &mut || pauses += 1,
        );
        assert!(agents.is_empty());
        assert_eq!((calls, pauses), (1, 0), "an error is not retried");
    }

    #[test]
    fn a_named_agent_must_be_selectable_on_the_chosen_harness() {
        let mut wrong_harness = step("code");
        wrong_harness.harness = Some("dsh".to_owned());
        wrong_harness.agent = Some("plan".to_owned());
        let error = choose(&catalog(), &wrong_harness).expect_err("dsh does not publish plan");
        let text = error.to_string();
        assert!(
            text.contains("`plan`") && text.contains("`dsh`"),
            "the refusal names the step's agent and harness: {text}"
        );
        assert!(
            text.contains("standard"),
            "the refusal lists what the harness publishes: {text}"
        );

        for (harness, name, why) in [
            ("dsh", "secret", "a hidden agent"),
            ("dsh", "sub", "a subagent-only agent"),
        ] {
            let mut candidate = step("code");
            candidate.harness = Some(harness.to_owned());
            candidate.agent = Some(name.to_owned());
            let error = choose(&catalog(), &candidate)
                .expect_err("an agent the harness does not publish as selectable is refused");
            assert!(
                error.to_string().contains(name) && error.to_string().contains(harness),
                "{why}: {error}"
            );
        }

        let mut bare = catalog();
        bare.push(CatalogHarness {
            id: "bare".to_owned(),
            label: "bare".to_owned(),
            available: true,
            managed: false,
            models: vec![CatalogModel {
                key: "bare/model".to_owned(),
                variants: Vec::new(),
            }],
            agents: Vec::new(),
        });
        let mut agentless = step("code");
        agentless.harness = Some("bare".to_owned());
        agentless.agent = Some("build".to_owned());
        let error = choose(&bare, &agentless).expect_err("bare publishes no agents");
        let text = error.to_string();
        assert!(
            text.contains("`build`") && text.contains("`bare`"),
            "the refusal names the agent and the harness: {text}"
        );

        let mut valid = step("code");
        valid.harness = Some("opencode-v2".to_owned());
        valid.agent = Some("plan".to_owned());
        let choice = choose(&catalog(), &valid).expect("plan is selectable on opencode-v2");
        assert_eq!(choice.agent.as_deref(), Some("plan"));
    }

    #[test]
    fn a_missing_flow_agent_falls_back_to_the_harness_default() {
        const AGENT: &str = "warp-flow-demo-flow-7f3a01";
        let mut step = step("code");
        step.harness = Some("dsh".to_owned());
        step.agent = Some(AGENT.to_owned());

        let choice = choose_for(&catalog(), &step, Some(AGENT)).expect("chosen");
        assert_eq!(choice.agent, None, "the step runs as the harness default");
        assert_eq!(choice.harness, "dsh");
        let fallback = choice.agent_fallback.expect("a fallback is recorded");
        assert_eq!(fallback.requested, AGENT);
        assert_eq!(
            fallback.reason,
            crate::harness::AGENT_FALLBACK_NOT_INSTALLED
        );

        // The same missing name is still refused when it is not this flow's agent.
        let error =
            choose_for(&catalog(), &step, None).expect_err("a manual agent stays fail-closed");
        assert!(error.to_string().contains("does not publish"), "{error}");
        let error = choose_for(&catalog(), &step, Some("warp-flow-other-flow-abcdef"))
            .expect_err("another flow's agent is not this flow's agent");
        assert!(error.to_string().contains("does not publish"), "{error}");

        // A published flow agent runs as itself with no fallback.
        let mut published = step.clone();
        published.agent = Some("standard".to_owned());
        let choice = choose_for(&catalog(), &published, Some("standard")).expect("chosen");
        assert_eq!(choice.agent.as_deref(), Some("standard"));
        assert!(choice.agent_fallback.is_none());
    }

    const MCP_TOKEN: &str = "mcp-test-token";
    const MCP_SESSION: &str = "ses_mcp_unit_test";

    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    enum McpDoorMode {
        RoundTrip,
        RefuseDisable,
        DropOnDisable,
        FailCreate,
        CloseOnPrompt,
    }

    struct McpFakeDoor {
        port: u16,
        records: Arc<Mutex<Vec<Value>>>,
        stop: Arc<AtomicBool>,
        handle: Option<JoinHandle<()>>,
    }

    impl McpFakeDoor {
        fn start(mode: McpDoorMode) -> Self {
            use std::net::TcpListener;

            let listener = TcpListener::bind(("127.0.0.1", 0)).expect("bind fake MCP door");
            let port = listener.local_addr().expect("listener address").port();
            listener
                .set_nonblocking(true)
                .expect("nonblocking listener");
            let records = Arc::new(Mutex::new(Vec::new()));
            let stop = Arc::new(AtomicBool::new(false));
            let thread_records = Arc::clone(&records);
            let thread_stop = Arc::clone(&stop);
            let handle = thread::Builder::new()
                .name("fake-mcp-door".to_owned())
                .spawn(move || {
                    while !thread_stop.load(Ordering::SeqCst) {
                        match listener.accept() {
                            Ok((stream, _)) => {
                                let records = Arc::clone(&thread_records);
                                thread::spawn(move || serve_mcp_fake(stream, mode, &records));
                            }
                            Err(error) if error.kind() == io::ErrorKind::WouldBlock => {
                                thread::sleep(Duration::from_millis(2));
                            }
                            Err(_) => return,
                        }
                    }
                })
                .expect("start fake MCP door thread");
            Self {
                port,
                records,
                stop,
                handle: Some(handle),
            }
        }

        fn mcp_enables(&self) -> Vec<bool> {
            lock(&self.records)
                .iter()
                .filter(|frame| {
                    frame.get("cmd").and_then(Value::as_str) == Some("harness")
                        && frame.get("method").and_then(Value::as_str) == Some("mcp_set")
                })
                .filter_map(|frame| frame.pointer("/params/enabled").and_then(Value::as_bool))
                .collect()
        }

        fn create_count(&self) -> usize {
            lock(&self.records)
                .iter()
                .filter(|frame| {
                    frame.get("cmd").and_then(Value::as_str) == Some("harness")
                        && frame.get("method").and_then(Value::as_str) == Some("create")
                })
                .count()
        }
    }

    impl Drop for McpFakeDoor {
        fn drop(&mut self) {
            self.stop.store(true, Ordering::SeqCst);
            if let Some(handle) = self.handle.take() {
                let _ = handle.join();
            }
        }
    }

    fn mcp_fake_send(stream: &mut TcpStream, frame: &Value) -> std::io::Result<()> {
        let mut line = serde_json::to_string(frame).map_err(io::Error::other)?;
        line.push('\n');
        stream.write_all(line.as_bytes())?;
        stream.flush()
    }

    fn mcp_fake_push(
        stream: &mut TcpStream,
        harness: &str,
        kind: &str,
        data: Value,
        subscription: &str,
    ) -> std::io::Result<()> {
        mcp_fake_send(
            stream,
            &json!({
                "event": "harness-event",
                "harness": harness,
                "type": kind,
                "session": MCP_SESSION,
                "data": data,
                "subscription": subscription,
            }),
        )
    }

    fn serve_mcp_fake(stream: TcpStream, mode: McpDoorMode, records: &Arc<Mutex<Vec<Value>>>) {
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
            .ok()
            .and_then(|frame| frame.get("auth").and_then(Value::as_str).map(str::to_owned))
            .as_deref()
            == Some(MCP_TOKEN);
        if !authenticated || mcp_fake_send(&mut writer, &json!({"ok": true})).is_err() {
            return;
        }

        let mut subscription = String::new();
        loop {
            line.clear();
            if !matches!(reader.read_line(&mut line), Ok(n) if n > 0) {
                return;
            }
            let Ok(frame) = serde_json::from_str::<Value>(line.trim()) else {
                return;
            };
            lock(records).push(frame.clone());
            let id = frame.get("id").cloned().unwrap_or(Value::Null);
            let cmd = frame.get("cmd").and_then(Value::as_str).unwrap_or_default();
            let method = frame.get("method").and_then(Value::as_str);
            let params = frame.get("params").cloned().unwrap_or(Value::Null);
            let harness = params
                .get("harness")
                .and_then(Value::as_str)
                .unwrap_or("dsh")
                .to_owned();

            let result = match (cmd, method) {
                ("ping", _) => mcp_fake_send(
                    &mut writer,
                    &json!({"id": id, "ok": true, "version": 4, "app": "warp-agent"}),
                ),
                ("harness", Some("metadata")) => {
                    let mut answer = metadata();
                    answer["id"] = id;
                    answer["ok"] = json!(true);
                    mcp_fake_send(&mut writer, &answer)
                }
                ("models", _) => {
                    let mut answer = models();
                    answer["id"] = id;
                    answer["ok"] = json!(true);
                    mcp_fake_send(&mut writer, &answer)
                }
                ("harness", Some("agents")) => {
                    mcp_fake_send(&mut writer, &json!({"id": id, "ok": true, "agents": []}))
                }
                ("subscribe", _) => {
                    subscription = frame
                        .get("subscription")
                        .and_then(Value::as_str)
                        .unwrap_or_default()
                        .to_owned();
                    mcp_fake_send(&mut writer, &json!({"id": id, "ok": true}))
                }
                ("harness", Some("mcp_set")) => {
                    if params.get("enabled").and_then(Value::as_bool) == Some(false) {
                        match mode {
                            McpDoorMode::RefuseDisable => mcp_fake_send(
                                &mut writer,
                                &json!({"id": id, "ok": false, "error": "unsupported mcp_set"}),
                            ),
                            McpDoorMode::DropOnDisable => {
                                let _ = writer.shutdown(Shutdown::Both);
                                return;
                            }
                            _ => mcp_fake_send(&mut writer, &json!({"id": id, "ok": true})),
                        }
                    } else {
                        mcp_fake_send(&mut writer, &json!({"id": id, "ok": true}))
                    }
                }
                ("harness", Some("create")) => {
                    if mode == McpDoorMode::FailCreate {
                        mcp_fake_send(
                            &mut writer,
                            &json!({"id": id, "ok": false, "error": "create refused"}),
                        )
                    } else {
                        let pushed = mcp_fake_push(
                            &mut writer,
                            &harness,
                            "session-changed",
                            json!({"title": params.get("title").cloned().unwrap_or(Value::Null)}),
                            &subscription,
                        );
                        pushed.and_then(|()| {
                            mcp_fake_send(&mut writer, &json!({"id": id, "ok": true}))
                        })
                    }
                }
                ("harness", Some("send_prompt")) => {
                    if mode == McpDoorMode::CloseOnPrompt {
                        let _ = writer.shutdown(Shutdown::Both);
                        return;
                    }
                    mcp_fake_send(&mut writer, &json!({"id": id, "ok": true})).and_then(|()| {
                        mcp_fake_push(
                            &mut writer,
                            &harness,
                            "session-status",
                            json!({"state": "idle"}),
                            &subscription,
                        )
                    })
                }
                ("harness", Some("transcript")) => mcp_fake_send(
                    &mut writer,
                    &json!({
                        "id": id,
                        "ok": true,
                        "messages": [{
                            "message": {"role": "assistant"},
                            "parts": [{"payload": {"kind": "text", "text": "ok"}}]
                        }]
                    }),
                ),
                _ => mcp_fake_send(&mut writer, &json!({"id": id, "ok": true})),
            };
            if result.is_err() {
                return;
            }
        }
    }

    fn mcp_request(workdir: &Path) -> StepRequest {
        let mut step = step("code");
        step.disable_mcp = true;
        StepRequest {
            step,
            issue: workdir.to_path_buf(),
            workdir: workdir.to_path_buf(),
            prompt: "Reply with ok".to_owned(),
            task: None,
            attempt: 1,
            session: Arc::new(Mutex::new(None)),
            progress: Arc::new(Mutex::new(SessionProgress::default())),
        }
    }

    #[test]
    fn mcp_disable_transport_failure_rolls_back_and_never_creates_a_session() {
        let dir = crate::test_support::TempDir::new();
        let fake = McpFakeDoor::start(McpDoorMode::DropOnDisable);
        let mut harness = DoorHarness::connect(fake.port, MCP_TOKEN).expect("connect");
        let error = harness
            .run(&mcp_request(dir.path()))
            .expect_err("dropped disable connection fails the step closed");
        assert!(error.to_string().contains("door"), "{error}");
        assert_eq!(
            fake.create_count(),
            0,
            "a session is never created when disable fails"
        );
        assert_eq!(
            fake.mcp_enables(),
            vec![false, true],
            "failed disable was followed by one best-effort enable rollback"
        );
    }

    #[test]
    fn mcp_disable_clean_refusal_fails_closed_without_rollback_calls() {
        let dir = crate::test_support::TempDir::new();
        let fake = McpFakeDoor::start(McpDoorMode::RefuseDisable);
        let mut harness = DoorHarness::connect(fake.port, MCP_TOKEN).expect("connect");
        let error = harness
            .run(&mcp_request(dir.path()))
            .expect_err("clean refusal fails closed");
        assert!(
            matches!(error, Error::McpDisableRefused { .. }),
            "a clean mcp_set refusal is typed as non-retryable disable refusal: {error:?}"
        );
        assert!(error.to_string().contains("Disable MCP"), "{error}");
        assert!(error.to_string().contains("unsupported mcp_set"), "{error}");
        assert_eq!(fake.create_count(), 0, "no session created");
        assert_eq!(fake.mcp_enables(), vec![false], "no redundant restore call");
    }

    #[test]
    fn mcp_guard_restores_once_when_a_later_step_fails() {
        let dir = crate::test_support::TempDir::new();
        let fake = McpFakeDoor::start(McpDoorMode::FailCreate);
        let mut harness = DoorHarness::connect(fake.port, MCP_TOKEN).expect("connect");
        let error = harness
            .run(&mcp_request(dir.path()))
            .expect_err("create fails the step");
        assert!(error.to_string().contains("create"), "{error}");
        assert_eq!(fake.create_count(), 1, "create was attempted");
        assert_eq!(
            fake.mcp_enables(),
            vec![false, true],
            "one disable and exactly one restore on error return"
        );
    }

    #[test]
    fn mcp_guard_restores_once_on_success() {
        let dir = crate::test_support::TempDir::new();
        let fake = McpFakeDoor::start(McpDoorMode::RoundTrip);
        let mut harness = DoorHarness::connect(fake.port, MCP_TOKEN).expect("connect");
        let outcome = harness
            .run(&mcp_request(dir.path()))
            .expect("round trip succeeds");
        assert!(
            matches!(outcome, StepOutcome::Done { ref text, .. } if text == "ok"),
            "{outcome:?}"
        );
        assert_eq!(
            fake.mcp_enables(),
            vec![false, true],
            "one disable and exactly one restore on success"
        );
    }

    #[test]
    fn mcp_guard_reconnects_passively_when_the_client_died_mid_step() {
        let dir = crate::test_support::TempDir::new();
        let fake = McpFakeDoor::start(McpDoorMode::CloseOnPrompt);
        let mut harness = DoorHarness::connect(fake.port, MCP_TOKEN).expect("connect");
        harness
            .run(&mcp_request(dir.path()))
            .expect_err("closed socket fails the step");
        assert_eq!(fake.create_count(), 1, "the session was created");
        assert_eq!(
            fake.mcp_enables(),
            vec![false, true],
            "restore succeeded over a fresh passive connection after socket loss"
        );
    }
}
