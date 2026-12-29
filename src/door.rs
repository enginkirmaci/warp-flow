//! warp-flow's door: a loopback, token-authenticated NDJSON server on std
//! threads.
//!
//! The wire is the family's ([ADR-0012], `warpui_kit_platform::door`): the
//! first line is `{"auth": "<token>"}`; a wrong token answers
//! `{"ok": false, "error": "auth"}` and closes; every line after that is one
//! request, `{"id": <int>, "cmd": "<verb>", ...params}`, and gets exactly one
//! answer carrying the same `id`, `{"id": <int>, "ok": true, ...payload}` or
//! `{"id": <int>, "ok": false, "error": "<sentence>"}`. A bad JSON line, a
//! missing `id` and an over-long line are error frames for `id: 0`, never a
//! panic and never a dropped connection — only the client leaves.
//!
//! [`PROTOCOL`] is warp-flow's own version, not warp-agent's: ADR-0012 says
//! each door's version moves with its own client. The schema of the documents
//! this door answers is [`SCHEMA_VERSION`].
//!
//! The seven verbs are the ADR's — [`cmd::RUNS`], [`cmd::RUN`],
//! [`cmd::ANSWER`], [`cmd::PAUSE`], [`cmd::RESUME`], [`cmd::ABANDON`] and
//! [`cmd::SUBSCRIBE`] — with [`cmd::PING`] for a liveness probe.
//! Board content is pull-only: `runs` answers the snapshot the window is
//! showing, and a subscriber hears `{"push": "board"}` (no payload) so it can
//! ask again. A run's payload rides whole, because the run screen wants it
//! live: `{"push": "run", "run": <RunSnapshot>}` whenever a host run's phase,
//! status or log changes. One subscription may be unfiltered or filtered to
//! one issue folder; a board change is global, so every subscriber hears it.
//! A subscribed connection is a stream from then on: no more requests are
//! read on it (the client opens a second connection for verbs).
//!
//! The app has no async runtime of its own, so this is std threads, the way
//! the family's blocking work is done: one thread for `accept`, one per
//! connection (with a writer thread fed by a channel), and one watcher that
//! diffs [`Host::snapshot`] every [`host::POLL_INTERVAL`] and fans changes out
//! through a registry of subscribers. The window publishes the snapshot it
//! adopted into a [`SharedBoard`], so the door answers what the window shows
//! and never runs a scan of its own: one source of truth.
//!
//! A connection costs threads, so both of the door's resources are bounded:
//! [`MAX_CONNECTIONS`] at once (a connection past it gets one refusal frame
//! and ends, and the registry is pruned as connections finish) and
//! [`HANDSHAKE_TIMEOUT`] to send the auth line, so a peer that connects and
//! says nothing is refused instead of parking a thread for the process's life.
//! The bound is on the handshake only; an authenticated connection may sit
//! quiet for as long as its client needs.
//!
//! The door is never a reason for the app to fail: [`Door::start`] returns a
//! bind/publish error for the caller to log, the window keeps working with the
//! door down, and the endpoint files are the client's problem. The token is
//! regenerated every launch, so a stale file grants nothing.
//!
//! [ADR-0012]: https://github.com/enginkirmaci/warp-suite/blob/main/docs/adr/0012-warp-flow-publishes-a-door-of-its-own.md

use std::collections::HashMap;
use std::io::{BufRead, BufReader, Write};
use std::net::{Shutdown, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{self, SyncSender, TrySendError};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use serde_json::{Value, json};
use warpui_kit_platform::door as kit;

use crate::host::{self, AnswerOutcome, Host, Phase};
use crate::paths::AppPaths;
use crate::store::Snapshot;

/// warp-flow's wire version: the verbs and frames in this module. It is its
/// own number (not warp-agent's `PROTOCOL`): each door's version moves with
/// its own client.
pub const PROTOCOL: u32 = 1;

/// The schema version of every document this door answers: `runs`, `run` and
/// the host snapshot.
pub const SCHEMA_VERSION: u32 = 1;

/// How often the watcher diffs the host's in-memory snapshot and the board
/// handle. This is a memory copy and a comparison, not a scan.
const WATCH_INTERVAL: Duration = host::POLL_INTERVAL;

/// How long [`Door::close`] waits for its threads to leave. A blocking engine
/// child is not the door's to kill; a bounded wait keeps the app's quit path
/// moving.
const CLOSE_TIMEOUT: Duration = Duration::from_millis(500);

/// How many connections the door serves at once. Each one costs a thread, a
/// writer thread and two descriptors, and this app has no async runtime to
/// multiplex them: an unbounded accept loop turns a client that keeps
/// connecting into unbounded threads. A healthy client opens one or two - the
/// window's own door client and warp-agent's Flow page - so this is far above
/// what the desktop holds. A connection past it is answered, not dropped, so
/// the caller can say what happened.
pub const MAX_CONNECTIONS: usize = 64;

/// How many queued push frames one subscriber's writer may lag behind by.
/// A subscriber whose writer falls this far behind is dropped rather than
/// letting the shared watch loop queue frames without bound; request answers
/// from the connection's own handler still block only that connection's
/// handler thread on the same bounded channel.
const PUSH_QUEUE_CAPACITY: usize = 64;

/// How long one socket write may block a connection's writer thread before
/// it errors and closes that connection. A stuck peer cannot pin a writer
/// thread (and its descriptors) forever.
const WRITE_TIMEOUT: Duration = Duration::from_secs(30);

/// How long an accepted connection has to send its auth line. A peer that
/// connects and never speaks owns a thread and a writer for as long as the
/// process lives, because the handshake read blocks with no other way out;
/// the deadline is what makes that a refused connection instead of a leak.
/// It is generous for a loopback client that already knows the token, and it
/// applies to the handshake only: see [`handle_connection`].
pub const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(3);

/// How long a door thread sleeps between checks of its stop flag. Short enough
/// that [`Door::close`] joins a sleeping watcher promptly, because the quit
/// callback runs it synchronously.
const STOP_SLICE: Duration = Duration::from_millis(25);

/// The verb vocabulary: a typo in a server or a probe breaks the build, not
/// the runtime.
pub mod cmd {
    pub const PING: &str = "ping";
    pub const RUNS: &str = "runs";
    pub const RUN: &str = "run";
    pub const ANSWER: &str = "answer";
    pub const PAUSE: &str = "pause";
    pub const RESUME: &str = "resume";
    pub const ABANDON: &str = "abandon";
    pub const SUBSCRIBE: &str = "subscribe";
}

/// The door endpoint as currently published; None until an instance binds.
pub fn read_endpoint() -> Option<(u16, String)> {
    kit::read_endpoint_in(&AppPaths::config_dir())
}

/// The board the window is showing, shared with the door.
///
/// The scan adopts a changed snapshot, the window publishes it here, and the
/// door's `runs` verb answers it — the door never scans. A revision counter
/// keeps the watcher from cloning a whole board every 250 ms just to find out
/// that nothing changed: [`SharedBoard::publish`] is the only writer and bumps
/// it.
#[derive(Clone, Default)]
pub struct SharedBoard {
    inner: Arc<BoardInner>,
}

#[derive(Default)]
struct BoardInner {
    value: Mutex<Option<Snapshot>>,
    revision: AtomicU64,
}

impl SharedBoard {
    /// A board with nothing published yet.
    pub fn new() -> Self {
        Self::default()
    }

    /// Replace the published board and mark it changed. Called on the window's
    /// scan-adopt path, never from a frame.
    pub fn publish(&self, snapshot: Snapshot) {
        *lock(&self.inner.value) = Some(snapshot);
        self.inner.revision.fetch_add(1, Ordering::SeqCst);
    }

    /// The published board, cloned for one answer. `None` until the first
    /// scan adopts something.
    pub fn read(&self) -> Option<Snapshot> {
        lock(&self.inner.value).clone()
    }

    /// How many times the board was published; the watcher's change check.
    pub fn revision(&self) -> u64 {
        self.inner.revision.load(Ordering::SeqCst)
    }
}

/// One subscriber's stream: the issue it follows (`None` is everything) and
/// the channel its frames go down.
struct Subscriber {
    /// The connection that owns this subscription, so EOF can remove it.
    id: u64,
    issue: Option<PathBuf>,
    lines: SyncSender<String>,
}

/// The bound door. Held by the window and closed on quit.
pub struct Door {
    inner: Arc<Inner>,
}

/// Everything the threads share. The listener itself lives in the accept
/// thread; the port is all `close` needs to wake it.
struct Inner {
    dir: PathBuf,
    port: u16,
    token: String,
    host: Arc<Host>,
    board: SharedBoard,
    running: AtomicBool,
    subscribers: Mutex<Vec<Subscriber>>,
    /// Live connection sockets by connection id, kept so [`Door::close`] can
    /// shut down idle (non-subscribed) connections and wake their handlers'
    /// blocking reads immediately. Each connection removes its own entry
    /// when its handler exits.
    sockets: Mutex<HashMap<u64, TcpStream>>,
    /// One handle per served connection, the writer thread's handle included.
    /// It is the live count the accept loop checks against
    /// [`MAX_CONNECTIONS`] and the list [`Door::close`] joins, so it is pruned
    /// as connections finish instead of only being drained at close.
    connections: Mutex<Vec<Connection>>,
    /// The id the next admitted connection takes. A thread names its own slot
    /// with it, because pruning can move every slot while it starts.
    next_connection: AtomicU64,
    accept: Mutex<Option<JoinHandle<()>>>,
    watch: Mutex<Option<JoinHandle<()>>>,
}

/// One served connection: the handler thread, which owns the read half and
/// the auth handshake, and the writer thread it feeds.
///
/// A connection is registered as a bare [`Connection::slot`] when the accept
/// loop admits it, and its threads are recorded as they are spawned. A slot
/// with no threads is a connection that is about to start; the `Option`s are
/// what let the accept loop hold its capacity before the handler thread
/// exists, so two accepts can never both take the last place. The id is how a
/// thread finds its own slot again: the registry is ordered by admission, but
/// a connection may finish and be pruned while another is still starting, so
/// "the last slot" is not this connection's.
struct Connection {
    id: u64,
    handler: Option<JoinHandle<()>>,
    writer: Option<JoinHandle<()>>,
}

impl Connection {
    /// A place held for a connection whose threads are not spawned yet.
    fn slot(id: u64) -> Self {
        Self {
            id,
            handler: None,
            writer: None,
        }
    }

    /// Both threads have left, so the connection holds nothing. A finished
    /// handle is still a finished connection: `is_finished` is what the count
    /// and the prune read, and joining is only how the process reclaims the
    /// thread's last bookkeeping.
    fn finished(&self) -> bool {
        self.handler
            .as_ref()
            .is_none_or(|handle| handle.is_finished())
            && self
                .writer
                .as_ref()
                .is_none_or(|handle| handle.is_finished())
    }
}

impl Door {
    /// Bind the door on a loopback port and publish `ipc.token` then
    /// `ipc.port` under `~/.warp/flow`.
    pub fn start(host: Arc<Host>, board: SharedBoard) -> std::io::Result<Self> {
        Self::start_in(AppPaths::config_dir(), host, board)
    }

    /// [`Door::start`] with an explicit publish directory: the probe seam, so
    /// no test writes into a developer's `~/.warp`.
    pub fn start_in(dir: PathBuf, host: Arc<Host>, board: SharedBoard) -> std::io::Result<Self> {
        let listener = TcpListener::bind(("127.0.0.1", 0))?;
        let port = listener.local_addr()?.port();
        let token = kit::random_token();
        std::fs::create_dir_all(&dir)?;
        publish_endpoint(&dir, port, &token)?;
        let inner = Arc::new(Inner {
            dir,
            port,
            token,
            host,
            board,
            running: AtomicBool::new(true),
            subscribers: Mutex::new(Vec::new()),
            sockets: Mutex::new(HashMap::new()),
            connections: Mutex::new(Vec::new()),
            next_connection: AtomicU64::new(1),
            accept: Mutex::new(None),
            watch: Mutex::new(None),
        });

        let accept = {
            let inner = Arc::clone(&inner);
            thread::Builder::new()
                .name("warp-flow-door".to_owned())
                .spawn(move || accept_loop(inner, listener))
        };
        let accept = match accept {
            Ok(handle) => handle,
            Err(error) => {
                remove_endpoint(&inner.dir, inner.port, &inner.token);
                return Err(error);
            }
        };
        *lock(&inner.accept) = Some(accept);

        let watch = {
            let inner = Arc::clone(&inner);
            thread::Builder::new()
                .name("warp-flow-door-watch".to_owned())
                .spawn(move || watch_loop(inner))
        };
        match watch {
            Ok(handle) => *lock(&inner.watch) = Some(handle),
            Err(error) => {
                // The accept thread is already running, so take the endpoint
                // down before reporting the failure.
                inner.running.store(false, Ordering::SeqCst);
                wake_accept(&inner);
                if let Some(handle) = lock(&inner.accept).take() {
                    join_within(handle, Instant::now() + CLOSE_TIMEOUT);
                }
                remove_endpoint(&inner.dir, inner.port, &inner.token);
                return Err(error);
            }
        }
        Ok(Self { inner })
    }

    /// The bound loopback port.
    pub fn port(&self) -> u16 {
        self.inner.port
    }

    /// The token this launch published.
    pub fn token(&self) -> &str {
        &self.inner.token
    }

    /// Stop the listener, drop the subscribers and join the door's threads
    /// with a bounded wait. Idempotent: the window's quit path and a probe may
    /// both call it.
    pub fn close(&self) {
        let inner = &self.inner;
        inner.running.store(false, Ordering::SeqCst);
        // std has no listener shutdown; one loopback connection of our own
        // wakes the blocking `accept`, and its loop then sees `running` off.
        wake_accept(inner);
        // Dropping the senders closes each writer's channel; the writer drains
        // what is queued, sends EOF and leaves.
        lock(&inner.subscribers).clear();
        // Shut down every live socket (including idle, non-subscribed ones) so
        // no handler stays parked in `read_frame` and no post-close request
        // can be served on a socket `inner` would otherwise keep alive.
        {
            let mut sockets = lock(&inner.sockets);
            for (_, socket) in sockets.drain() {
                let _ = socket.shutdown(Shutdown::Both);
            }
        }
        let deadline = Instant::now() + CLOSE_TIMEOUT;
        if let Some(handle) = lock(&inner.accept).take() {
            join_within(handle, deadline);
        }
        if let Some(handle) = lock(&inner.watch).take() {
            join_within(handle, deadline);
        }
        // A connection's writer channel closes when its handler drops the
        // sender in `handle_connection`; a handler blocked on a read sees the
        // peer's EOF or its own handshake deadline and leaves.
        let connections: Vec<Connection> = lock(&inner.connections).drain(..).collect();
        for connection in connections {
            if let Some(handle) = connection.handler {
                join_within(handle, deadline);
            }
            if let Some(handle) = connection.writer {
                join_within(handle, deadline);
            }
        }
    }

    /// Remove the published endpoint, but only when the files still name this
    /// instance: a newer launch owns the directory then.
    pub fn unpublish(&self) {
        remove_endpoint(&self.inner.dir, self.inner.port, &self.inner.token);
    }
}

/// Publish the endpoint: token first, because a reader that sees a port is
/// entitled to its token, and both files private from the open (see
/// [`kit::write_private`]).
fn publish_endpoint(dir: &Path, port: u16, token: &str) -> std::io::Result<()> {
    let token_path = kit::token_file_in(dir);
    kit::write_private(&token_path, token)?;
    kit::restrict_perms(&token_path);
    let port_path = kit::port_file_in(dir);
    if let Err(error) = kit::write_private(&port_path, &format!("{port}\n")) {
        // A port-less token file is no endpoint: do not leave half a
        // publication behind.
        let _ = std::fs::remove_file(&token_path);
        return Err(error);
    }
    kit::restrict_perms(&port_path);
    Ok(())
}

/// Remove the endpoint files only when they still hold this instance's port
/// and token.
fn remove_endpoint(dir: &Path, port: u16, token: &str) {
    let ours = |file: &Path, value: &str| {
        std::fs::read_to_string(file).is_ok_and(|current| current.trim() == value)
    };
    let port = port.to_string();
    if ours(&kit::port_file_in(dir), &port) {
        let _ = std::fs::remove_file(kit::port_file_in(dir));
    }
    if ours(&kit::token_file_in(dir), token) {
        let _ = std::fs::remove_file(kit::token_file_in(dir));
    }
}

/// Close our own loopback connection so a blocking `accept` returns.
fn wake_accept(inner: &Inner) {
    let _ = TcpStream::connect(("127.0.0.1", inner.port));
}

fn accept_loop(inner: Arc<Inner>, listener: TcpListener) {
    loop {
        match listener.accept() {
            Ok((stream, _)) => {
                if !inner.running.load(Ordering::SeqCst) {
                    break;
                }
                // The registry is pruned before it is counted, so a client that
                // opened a hundred short-lived connections is not refused for
                // connections that have already left.
                let Some(id) = admit(&inner) else {
                    refuse_connection(stream);
                    continue;
                };
                let connection = Arc::clone(&inner);
                let handler = thread::Builder::new()
                    .name("warp-flow-door-conn".to_owned())
                    .spawn(move || handle_connection(connection, id, stream));
                match handler {
                    Ok(handler) => own_handler(&inner, id, handler),
                    Err(error) => {
                        release(&inner, id);
                        tracing::warn!("warp-flow's door could not serve a connection: {error}");
                    }
                }
            }
            Err(error) => {
                if !inner.running.load(Ordering::SeqCst) {
                    break;
                }
                tracing::warn!("warp-flow's door could not accept a connection: {error}");
            }
        }
    }
}

/// Take a slot for one connection, or say that the door is full. The count is
/// the live connections' slots, so a slot is given back the moment the
/// connection's threads have both left.
fn admit(inner: &Inner) -> Option<u64> {
    let mut connections = lock(&inner.connections);
    connections.retain(|connection| !connection.finished());
    if connections.len() >= MAX_CONNECTIONS {
        return None;
    }
    let id = inner.next_connection.fetch_add(1, Ordering::SeqCst);
    connections.push(Connection::slot(id));
    Some(id)
}

/// Record the handler thread against the slot `admit` took for `id`. The slot
/// may already be gone - a door closing drains the registry - in which case
/// the thread still runs out its connection and no one joins it, which is the
/// same bargain [`join_within`] makes.
fn own_handler(inner: &Inner, id: u64, handle: JoinHandle<()>) {
    if let Some(slot) = lock(&inner.connections)
        .iter_mut()
        .find(|connection| connection.id == id)
    {
        slot.handler = Some(handle);
    }
}

/// The same for the writer half, spawned by the handler once it has a write
/// socket.
fn own_writer(inner: &Inner, id: u64, handle: JoinHandle<()>) {
    if let Some(slot) = lock(&inner.connections)
        .iter_mut()
        .find(|connection| connection.id == id)
    {
        slot.writer = Some(handle);
    }
}

/// Give back the slot `id` held when no thread came to own it: the handler
/// thread could not be spawned, or its writer could not be.
fn release(inner: &Inner, id: u64) {
    lock(&inner.connections).retain(|connection| connection.id != id);
}

/// Refuse a connection the door has no capacity for: one error frame naming
/// the limit, then EOF. It is a frame, not a silent close, because a client
/// that cannot tell "full" from "crashed" would retry the wrong thing. It is
/// not authenticated yet, so it carries no `id`: the same shape as the auth
/// refusal, which is the family's answer to a frame with no request behind it.
fn refuse_connection(mut stream: TcpStream) {
    let frame = json!({
        "ok": false,
        "error": format!("warp-flow's door is serving its {MAX_CONNECTIONS} connections; try again"),
    });
    // The client may never read this: a bounded write keeps the accept loop
    // from parking on a peer that connected and stopped reading.
    let _ = stream.set_write_timeout(Some(HANDSHAKE_TIMEOUT));
    if stream.write_all(frame.to_string().as_bytes()).is_ok() {
        let _ = stream.write_all(b"\n");
    }
    let _ = stream.shutdown(Shutdown::Both);
}

/// The watcher: the door learns that a run or the board changed on its own,
/// so the render path never has to tell it anything. It copies the host's
/// in-memory snapshot and compares revisions of the board handle; a changed
/// run is pushed whole, a changed board as a contentless notification.
fn watch_loop(inner: Arc<Inner>) {
    let mut last_host = host::HostSnapshot::default();
    let mut last_board = inner.board.revision();
    while sleep_until_stopped(&inner, WATCH_INTERVAL) {
        let next = inner.host.snapshot();
        for run in &next.runs {
            if last_host.run(&run.issue) == Some(run) {
                continue;
            }
            match serde_json::to_value(run) {
                Ok(value) => {
                    let frame = json!({"push": "run", "run": value}).to_string();
                    fan_out(&inner, Some(&run.issue), &frame);
                }
                Err(error) => {
                    tracing::warn!("warp-flow's door could not publish a run change: {error}");
                }
            }
        }
        last_host = next;
        let revision = inner.board.revision();
        if revision != last_board {
            last_board = revision;
            fan_out(&inner, None, &json!({"push": "board"}).to_string());
        }
    }
}

/// Sleep for `duration` in short slices, returning false as soon as the door
/// is asked to stop. A single long sleep would make [`Door::close`] wait for
/// it.
fn sleep_until_stopped(inner: &Inner, duration: Duration) -> bool {
    let mut slept = Duration::ZERO;
    while slept < duration {
        if !inner.running.load(Ordering::SeqCst) {
            return false;
        }
        let slice = STOP_SLICE.min(duration - slept);
        thread::sleep(slice);
        slept += slice;
    }
    inner.running.load(Ordering::SeqCst)
}

/// Fan one frame out to the subscribers it concerns. `None` means a global
/// frame (the board notification) and goes to every subscriber; `Some(issue)`
/// is a run change and skips subscriptions filtered to another issue. A
/// subscriber whose channel is closed or whose push queue is full has stopped
/// keeping up and is dropped (and its socket shut down), so the shared watch
/// loop never blocks on one slow client.
fn fan_out(inner: &Inner, issue: Option<&Path>, frame: &str) {
    let mut dropped = Vec::new();
    {
        let mut subscribers = lock(&inner.subscribers);
        subscribers.retain(|subscriber| {
            let wanted = issue.is_none_or(|issue| {
                subscriber
                    .issue
                    .as_deref()
                    .is_none_or(|filter| filter == issue)
            });
            if !wanted {
                return true;
            }
            match subscriber.lines.try_send(frame.to_owned()) {
                Ok(()) => true,
                Err(TrySendError::Full(_)) | Err(TrySendError::Disconnected(_)) => {
                    dropped.push(subscriber.id);
                    false
                }
            }
        });
    }
    for id in dropped {
        if let Some(socket) = lock(&inner.sockets).remove(&id) {
            let _ = socket.shutdown(Shutdown::Both);
        }
    }
}

/// Removes a connection's entry from [`Inner::sockets`] when its handler exits
/// by any path (early return, EOF or unwind).
struct SocketRegistration {
    inner: Arc<Inner>,
    id: u64,
}

impl Drop for SocketRegistration {
    fn drop(&mut self) {
        lock(&self.inner.sockets).remove(&self.id);
    }
}

/// One connection: an auth line, then one request at a time until the client
/// leaves (or, after `subscribe`, until the connection closes).
fn handle_connection(inner: Arc<Inner>, id: u64, stream: TcpStream) {
    let _ = stream.set_nodelay(true);
    let Ok(socket) = stream.try_clone() else {
        release(&inner, id);
        return;
    };
    if !inner.running.load(Ordering::SeqCst) {
        release(&inner, id);
        let _ = socket.shutdown(Shutdown::Both);
        return;
    }
    lock(&inner.sockets).insert(id, socket);
    let _socket_registration = SocketRegistration {
        inner: Arc::clone(&inner),
        id,
    };
    let Ok(write_half) = stream.try_clone() else {
        release(&inner, id);
        return;
    };
    let (lines, incoming) = mpsc::sync_channel::<String>(PUSH_QUEUE_CAPACITY);
    let writer = thread::Builder::new()
        .name("warp-flow-door-writer".to_owned())
        .spawn(move || write_loop(write_half, incoming));
    let Ok(writer) = writer else {
        release(&inner, id);
        return;
    };
    own_writer(&inner, id, writer);

    let mut reader = BufReader::new(stream);
    // The handshake is the one read with a deadline. A client that connects
    // and never sends its auth line would otherwise hold this thread, the
    // writer and two descriptors for the process's whole life. After the
    // welcome the connection is a request/answer stream whose quiet periods
    // are the client's business: a subscriber waits minutes between pushes.
    if reader
        .get_ref()
        .set_read_timeout(Some(HANDSHAKE_TIMEOUT))
        .is_err()
    {
        return;
    }
    let deadline = Instant::now() + HANDSHAKE_TIMEOUT;
    let first = read_frame_until(&mut reader, Some(deadline));
    if matches!(first, Frame::Eof) {
        return;
    }
    let authed = match &first {
        Frame::Line(line) => serde_json::from_str::<Value>(line)
            .ok()
            .and_then(|frame| frame.get("auth").and_then(Value::as_str).map(str::to_owned))
            .is_some_and(|auth| kit::token_matches(&auth, &inner.token)),
        Frame::TooLong | Frame::Invalid | Frame::Eof => false,
    };
    if !authed {
        // The kit's compare is length-checked and byte-folded; the refusal is
        // the family's one frame and the connection then ends.
        let _ = lines.send(json!({"ok": false, "error": "auth"}).to_string());
        return;
    }
    // The handshake is over: an authenticated connection may sit silent
    // between requests, and a subscriber's stream is idle by design.
    if reader.get_ref().set_read_timeout(None).is_err() {
        return;
    }
    if lines.send(json!({"ok": true}).to_string()).is_err() {
        return;
    }

    loop {
        match read_frame(&mut reader) {
            Frame::Eof => break,
            Frame::TooLong => {
                let frame = kit::answer_frame(
                    0,
                    Err(format!("frame exceeds the {} byte line cap", kit::MAX_LINE)),
                );
                if lines.send(frame.to_string()).is_err() {
                    break;
                }
            }
            Frame::Invalid => {
                let frame = kit::answer_frame(0, Err("frame is not valid utf-8".to_owned()));
                if lines.send(frame.to_string()).is_err() {
                    break;
                }
            }
            Frame::Line(line) => {
                // A blank line is not a request: warp-agent skips it too.
                if line.trim().is_empty() {
                    continue;
                }
                match handle_request(&inner, &line) {
                    Reply::Answer(frame) => {
                        if lines.send(frame.to_string()).is_err() {
                            break;
                        }
                    }
                    Reply::Subscribed { issue, ack } => {
                        // The ack goes out before the subscription exists, so
                        // the first pushed frame can never overtake it.
                        if lines.send(ack.to_string()).is_err() {
                            break;
                        }
                        lock(&inner.subscribers).push(Subscriber {
                            id,
                            issue,
                            lines: lines.clone(),
                        });
                        // The registry's clone keeps the writer channel open
                        // while this subscriber is live. Dropping the handler's
                        // own sender here is what lets `close()` close the
                        // channel, EOF the client and wake this read loop.
                        drop(lines);
                        // A subscribed connection is a stream: no more request
                        // lines are handled on it, but the read half is still
                        // watched so the peer's EOF removes its subscriber and
                        // frees the connection slot. Without this a quiet door
                        // parks dead subscribers until its next fan-out, and
                        // enough connect-subscribe-close cycles fill the cap.
                        while !matches!(read_frame(&mut reader), Frame::Eof) {}
                        lock(&inner.subscribers).retain(|subscriber| subscriber.id != id);
                        return;
                    }
                }
            }
        }
    }
}

/// The writer half of one connection: frames from the channel, one JSON
/// document per line, then EOF.
fn write_loop(mut stream: TcpStream, incoming: mpsc::Receiver<String>) {
    if stream.set_write_timeout(Some(WRITE_TIMEOUT)).is_err() {
        let _ = stream.shutdown(Shutdown::Both);
        return;
    }
    for line in incoming {
        if stream.write_all(line.as_bytes()).is_err()
            || stream.write_all(b"\n").is_err()
            || stream.flush().is_err()
        {
            break;
        }
    }
    let _ = stream.shutdown(Shutdown::Both);
}

/// One line of the wire, as read. `TooLong` keeps the connection: the rest of
/// that line is consumed, ignored and answered with an error frame.
enum Frame {
    Line(String),
    TooLong,
    Invalid,
    Eof,
}

/// Read one NDJSON line, capped at the kit's [`kit::MAX_LINE`]. An over-long
/// line is drained to its newline instead of being buffered without bound, so
/// a hostile client cannot allocate the door's memory and the connection stays
/// usable.
///
/// A read timeout is the handshake deadline having passed: it is no line, so
/// it ends the connection the way a gone client does.
fn read_frame(reader: &mut BufReader<TcpStream>) -> Frame {
    read_frame_until(reader, None)
}

/// [`read_frame`] with an absolute deadline, used for the handshake: a peer
/// that trickles bytes must still lose the connection when the deadline
/// passes, not extend it with every read.
fn read_frame_until(reader: &mut BufReader<TcpStream>, deadline: Option<Instant>) -> Frame {
    let mut line = Vec::new();
    let mut over = false;
    loop {
        if let Some(deadline) = deadline {
            let Some(remaining) = deadline.checked_duration_since(Instant::now()) else {
                return Frame::Eof;
            };
            if remaining.is_zero() || reader.get_ref().set_read_timeout(Some(remaining)).is_err() {
                return Frame::Eof;
            }
        }
        let (newline, len) = {
            let chunk = match reader.fill_buf() {
                Ok(chunk) => chunk,
                Err(error)
                    if matches!(
                        error.kind(),
                        std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                    ) =>
                {
                    return Frame::Eof;
                }
                Err(_) => return Frame::Eof,
            };
            if chunk.is_empty() {
                // A partial frame with the client gone is not a frame.
                return Frame::Eof;
            }
            let newline = chunk.iter().position(|byte| *byte == b'\n');
            let kept = newline.unwrap_or(chunk.len());
            if !over {
                line.extend_from_slice(&chunk[..kept]);
                over = line.len() > kit::MAX_LINE;
                if over {
                    line.clear();
                }
            }
            (newline, chunk.len())
        };
        reader.consume(newline.map_or(len, |index| index + 1));
        if newline.is_some() {
            return if over {
                Frame::TooLong
            } else {
                match String::from_utf8(line) {
                    Ok(line) => Frame::Line(line),
                    Err(_) => Frame::Invalid,
                }
            };
        }
    }
}

/// The answer to one request line: one frame, or the subscription this
/// connection becomes.
enum Reply {
    Answer(Value),
    Subscribed { issue: Option<PathBuf>, ack: Value },
}

fn handle_request(inner: &Inner, line: &str) -> Reply {
    let request = match serde_json::from_str::<Value>(line) {
        Ok(request) => request,
        Err(error) => {
            return Reply::Answer(kit::answer_frame(0, Err(format!("bad frame: {error}"))));
        }
    };
    let Some(id) = request.get("id").and_then(Value::as_u64) else {
        return Reply::Answer(kit::answer_frame(0, Err("missing id".to_owned())));
    };
    if !inner.running.load(Ordering::SeqCst) {
        return Reply::Answer(kit::answer_frame(
            id,
            Err("warp-flow's door is closed".to_owned()),
        ));
    }
    let command = request.get("cmd").and_then(Value::as_str).unwrap_or("");
    if command == cmd::SUBSCRIBE {
        return match issue_filter(&request) {
            Ok(issue) => Reply::Subscribed {
                issue,
                ack: kit::answer_frame(id, Ok(json!({"protocol": PROTOCOL}))),
            },
            Err(error) => Reply::Answer(kit::answer_frame(id, Err(error))),
        };
    }
    Reply::Answer(kit::answer_frame(id, serve(inner, command, &request)))
}

/// The optional `issue` filter of a subscription: absent (or null) is every
/// run, a path is one run, and a non-string or empty value is an error.
fn issue_filter(request: &Value) -> Result<Option<PathBuf>, String> {
    match request.get("issue") {
        None | Some(Value::Null) => Ok(None),
        Some(value) => {
            let Some(raw) = value.as_str().map(str::trim).filter(|raw| !raw.is_empty()) else {
                return Err("issue must be a path string".to_owned());
            };
            Ok(Some(canonical(Path::new(raw))))
        }
    }
}

/// The verb table. Every failure here is one `{"ok": false, "error"}` frame
/// with the same `id`; the host's own sentence is carried through unchanged for
/// a refused pause, resume, abandon or answer.
fn serve(inner: &Inner, command: &str, request: &Value) -> Result<Value, String> {
    if !inner.running.load(Ordering::SeqCst) {
        return Err("warp-flow's door is closed".to_owned());
    }
    match command {
        cmd::PING => Ok(json!({
            "app": "warp-flow",
            "protocol": PROTOCOL,
            "schema_version": SCHEMA_VERSION,
        })),
        cmd::RUNS => serve_runs(inner),
        cmd::RUN => serve_run(inner, request),
        cmd::ANSWER => serve_answer(inner, request),
        cmd::PAUSE => drive(inner, request, Host::pause),
        cmd::RESUME => drive(inner, request, Host::resume),
        cmd::ABANDON => drive(inner, request, Host::abandon),
        other => Err(format!("unknown command: {other}")),
    }
}

/// `runs`: the board the window is showing plus the host's live runs. The
/// board is the scan's snapshot, not a second scan.
fn serve_runs(inner: &Inner) -> Result<Value, String> {
    let board = inner.board.read();
    let repos = match &board {
        Some(board) => serde_json::to_value(&board.repos)
            .map_err(|error| format!("could not serialize the board: {error}"))?,
        None => Value::Array(Vec::new()),
    };
    let host = serde_json::to_value(inner.host.snapshot())
        .map_err(|error| format!("could not serialize the host: {error}"))?;
    Ok(json!({"schema_version": SCHEMA_VERSION, "repos": repos, "host": host}))
}

/// `run`: one run's board detail (`null` only while the 2 s scan has not yet
/// adopted a folder the host already knows) and the host's live run (`null`
/// when this window never drove it). An issue in neither is the error.
fn serve_run(inner: &Inner, request: &Value) -> Result<Value, String> {
    let (named, issue) = issue_param(request)?;
    let host = inner.host.snapshot();
    let host_run = host.run(&issue).cloned();
    let board = inner.board.read();
    let board_run = board
        .as_ref()
        .and_then(|board| board.runs().find(|run| run.dir == issue));
    if host_run.is_none() && board_run.is_none() {
        return Err(format!("no run for issue `{named}`"));
    }
    let run = match board_run {
        Some(run) => serde_json::to_value(run)
            .map_err(|error| format!("could not serialize the run: {error}"))?,
        None => Value::Null,
    };
    let host_run = match &host_run {
        Some(run) => serde_json::to_value(run)
            .map_err(|error| format!("could not serialize the host run: {error}"))?,
        None => Value::Null,
    };
    Ok(json!({
        "schema_version": SCHEMA_VERSION,
        "run": run,
        "host": host_run,
    }))
}

/// `answer`: the host owns the one file this app writes, so the door and the
/// run screen share one writer. The answer also continues a run this window
/// drove to its question; the host's [`AnswerOutcome`] says which happened.
fn serve_answer(inner: &Inner, request: &Value) -> Result<Value, String> {
    let (_, issue) = issue_param(request)?;
    let question = text_param(request, "question")?;
    let text = text_param(request, "text")?;
    // The host owns the one resolver: the door and the run screen must not be
    // able to disagree about which file an answer lands in.
    let question = host::resolve_question(&issue, Path::new(question))?;
    let outcome = inner.host.answer(&issue, &question, text)?;
    let outcome = match outcome {
        AnswerOutcome::Resumed => "resumed",
        AnswerOutcome::Recorded => "recorded",
    };
    Ok(json!({"outcome": outcome}))
}

/// `pause`, `resume`, `abandon`: the host's action, then the phase it left the
/// run in. A refusal is the host's own sentence in `error`.
fn drive(
    inner: &Inner,
    request: &Value,
    action: fn(&Host, &Path) -> Result<(), String>,
) -> Result<Value, String> {
    let (_, issue) = issue_param(request)?;
    action(&inner.host, &issue)?;
    Ok(json!({
        "phase": inner.host.phase(&issue).map_or("unknown", Phase::as_str),
    }))
}

/// The required `issue` parameter: the caller's spelling for messages, and the
/// canonical folder for lookups, because every run is identified by it.
fn issue_param(request: &Value) -> Result<(String, PathBuf), String> {
    let named = text_param(request, "issue")?;
    let issue = canonical(Path::new(named));
    Ok((named.to_owned(), issue))
}

/// One required non-empty string parameter, trimmed.
fn text_param<'a>(request: &'a Value, name: &str) -> Result<&'a str, String> {
    request
        .get(name)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .ok_or_else(|| format!("{name} is required"))
}

/// A path with its symlinks resolved when possible, so two spellings of one
/// issue folder are one key — the same rule the store's scan and the host use.
fn canonical(path: &Path) -> PathBuf {
    path.canonicalize().unwrap_or_else(|_| path.to_path_buf())
}

/// Wait for one thread to finish, at most until `deadline`; after that the
/// handle is dropped and the thread is left to the process (a blocking engine
/// has no cancellation point the door can reach).
fn join_within(handle: JoinHandle<()>, deadline: Instant) {
    while !handle.is_finished() {
        if Instant::now() >= deadline {
            return;
        }
        thread::sleep(Duration::from_millis(2));
    }
    let _ = handle.join();
}

/// Lock a mutex, treating a poisoned lock as a plain value: a panicked
/// connection must not take the door down with it.
fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn scratch_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("warp-flow-door-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("scratch dir");
        dir
    }

    fn bare_inner(running: bool) -> Arc<Inner> {
        Arc::new(Inner {
            dir: scratch_dir("bare"),
            port: 0,
            token: "test-token".to_owned(),
            host: Arc::new(Host::new()),
            board: SharedBoard::new(),
            running: AtomicBool::new(running),
            subscribers: Mutex::new(Vec::new()),
            sockets: Mutex::new(HashMap::new()),
            connections: Mutex::new(Vec::new()),
            next_connection: AtomicU64::new(1),
            accept: Mutex::new(None),
            watch: Mutex::new(None),
        })
    }

    #[test]
    fn close_shuts_idle_connections_and_refuses_post_close_verbs() {
        use std::io::Read;

        let publish = scratch_dir("close-idle-publish");
        let host = Arc::new(Host::new());
        let server = Door::start_in(publish.clone(), host, SharedBoard::new()).expect("door binds");
        let mut client = TcpStream::connect(("127.0.0.1", server.port())).expect("connect");
        client
            .set_read_timeout(Some(Duration::from_secs(2)))
            .expect("read timeout");
        client
            .write_all(format!("{{\"auth\":\"{}\"}}\n", server.token()).as_bytes())
            .expect("send auth");
        let mut reader = BufReader::new(client.try_clone().expect("clone client"));
        let mut line = String::new();
        reader.read_line(&mut line).expect("welcome line");
        assert_eq!(
            serde_json::from_str::<Value>(&line).expect("welcome json"),
            json!({"ok": true})
        );
        // Idle and authenticated, but NOT subscribed.
        let opened = Instant::now();
        server.close();
        assert!(
            opened.elapsed() < Duration::from_secs(2),
            "close did not wake an idle connection promptly"
        );
        let mut byte = [0u8; 1];
        match reader.read(&mut byte) {
            Ok(0) => {}
            Err(error) if error.kind() == std::io::ErrorKind::ConnectionReset => {}
            other => panic!("expected EOF after close, got {other:?}"),
        }
        assert!(
            lock(&server.inner.sockets).is_empty(),
            "sockets drained on close"
        );

        let Reply::Answer(answer) = handle_request(&server.inner, "{\"id\":7,\"cmd\":\"ping\"}")
        else {
            panic!("expected an answer, not a subscription");
        };
        assert_eq!(answer["ok"], false, "{answer}");
        assert!(
            serve(&server.inner, cmd::RESUME, &json!({"issue": "/tmp"})).is_err(),
            "drive verbs refuse after close before touching the host"
        );
        server.unpublish();
        let _ = std::fs::remove_dir_all(publish);
    }

    #[test]
    fn a_full_push_queue_drops_only_the_slow_subscriber() {
        let inner = bare_inner(true);
        let (slow_tx, _slow_rx) = mpsc::sync_channel::<String>(2);
        slow_tx.send("one".to_owned()).expect("fill 1");
        slow_tx.send("two".to_owned()).expect("fill 2");
        let (fast_tx, fast_rx) = mpsc::sync_channel::<String>(4);
        lock(&inner.subscribers).push(Subscriber {
            id: 1,
            issue: None,
            lines: slow_tx,
        });
        lock(&inner.subscribers).push(Subscriber {
            id: 2,
            issue: Some(PathBuf::from("/issue/a")),
            lines: fast_tx,
        });

        fan_out(&inner, Some(Path::new("/issue/a")), "{\"push\":\"run\"}");
        let subscribers = lock(&inner.subscribers);
        assert_eq!(subscribers.len(), 1, "full queue subscriber dropped");
        assert_eq!(subscribers[0].id, 2);
        drop(subscribers);
        assert_eq!(fast_rx.recv().ok().as_deref(), Some("{\"push\":\"run\"}"));

        // A request after close is refused with its own id in handle_request.
        inner.running.store(false, Ordering::SeqCst);
        let Reply::Answer(answer) = handle_request(&inner, "{\"id\":42,\"cmd\":\"ping\"}") else {
            panic!("expected an answer");
        };
        assert_eq!(answer["id"], 42);
        assert_eq!(answer["ok"], false);
    }

    #[test]
    fn a_shared_board_reports_only_publishes_as_changes() {
        let board = SharedBoard::new();
        assert_eq!(board.revision(), 0);
        assert!(board.read().is_none());
        board.publish(Snapshot::default());
        assert_eq!(board.revision(), 1);
        assert_eq!(board.read(), Some(Snapshot::default()));
    }

    /// A scratch issue folder with a `questions/` folder inside it.
    fn issue_folder(tag: &str) -> PathBuf {
        let issue = scratch_dir(tag).join("issue");
        std::fs::create_dir_all(issue.join("questions")).expect("questions folder");
        issue
    }

    #[test]
    fn a_question_name_resolves_both_ways() {
        // The two legitimate spellings are joined and canonicalized; the
        // resolver is the host's, so the door and the run screen share it.
        let issue = issue_folder("resolve-forms");
        let named = issue.join("questions/01.md");
        std::fs::write(&named, "---\nstate: open\n---\n# Question\n").expect("question");
        let resolved = issue.canonicalize().expect("canonical issue");
        let expected = named.canonicalize().expect("canonical question");

        assert_eq!(
            host::resolve_question(&issue, Path::new("01.md")).expect("bare name"),
            expected
        );
        assert_eq!(
            host::resolve_question(&issue, Path::new("questions/01.md")).expect("folder-relative"),
            expected
        );
        assert_eq!(
            host::resolve_question(&issue, &named).expect("absolute inside"),
            expected
        );
        let _ = std::fs::remove_dir_all(resolved.parent().unwrap_or(&resolved));
    }

    #[test]
    fn an_absolute_path_outside_the_issue_folder_is_refused() {
        // This used to pass an absolute path through untouched, which let a
        // door client rewrite any `.md` file on the machine.
        let issue = issue_folder("resolve-absolute");
        let elsewhere = scratch_dir("resolve-absolute-elsewhere").join("01.md");
        std::fs::write(&elsewhere, "---\nstate: open\n---\n# Elsewhere\n").expect("elsewhere");

        let error = host::resolve_question(&issue, &elsewhere)
            .expect_err("an absolute path outside the folder is refused");
        assert!(error.contains("is not a question in"), "{error}");
    }

    #[test]
    fn a_climbing_relative_path_is_refused() {
        let issue = issue_folder("resolve-climb");
        // `../../etc/passwd` is the shape the old `starts_with` guard accepted:
        // the join kept the `..` components, and component comparison read the
        // prefix as containment.
        let error = host::resolve_question(&issue, Path::new("../../etc/passwd"))
            .expect_err("a climbing path is refused");
        assert!(error.contains("is not a question in"), "{error}");

        let error = host::resolve_question(&issue, Path::new("questions/../../etc/passwd"))
            .expect_err("a climb out of questions/ is refused");
        assert!(error.contains("is not a question in"), "{error}");
    }

    #[test]
    fn a_symlink_pointing_outside_the_issue_folder_is_refused() {
        let issue = issue_folder("resolve-symlink");
        let outside = scratch_dir("resolve-symlink-target").join("secret.md");
        std::fs::write(&outside, "---\nstate: open\n---\n# Outside\n").expect("outside file");
        let link = issue.join("questions/01.md");
        std::os::unix::fs::symlink(&outside, &link).expect("symlink");

        let error = host::resolve_question(&issue, Path::new("questions/01.md"))
            .expect_err("a symlink out of the folder is refused");
        assert!(error.contains("is not a question in"), "{error}");
    }

    #[test]
    fn a_question_must_be_a_regular_markdown_file() {
        let issue = issue_folder("resolve-shape");
        // A directory named like a question is not a question.
        std::fs::create_dir_all(issue.join("questions/02.md")).expect("directory");
        let error =
            host::resolve_question(&issue, Path::new("02.md")).expect_err("a directory is refused");
        assert!(error.contains("regular .md file"), "{error}");

        // Neither is a file that is not markdown.
        std::fs::write(issue.join("questions/03.txt"), "no\n").expect("text file");
        let error = host::resolve_question(&issue, Path::new("03.txt"))
            .expect_err("a non-markdown file is refused");
        assert!(error.contains("regular .md file"), "{error}");
    }

    #[test]
    fn an_endpoint_is_published_token_first_and_removed_only_when_ours() {
        let dir = scratch_dir("endpoint");
        publish_endpoint(&dir, 51234, "token-a").expect("publish");
        assert_eq!(
            std::fs::read_to_string(kit::token_file_in(&dir)).expect("token file"),
            "token-a"
        );
        assert_eq!(
            std::fs::read_to_string(kit::port_file_in(&dir)).expect("port file"),
            "51234\n"
        );
        assert_eq!(kit::read_endpoint_in(&dir), Some((51234, "token-a".into())));

        // Another instance took the directory: this door must not remove it.
        kit::write_private(&kit::port_file_in(&dir), "51235\n").expect("other port");
        kit::write_private(&kit::token_file_in(&dir), "token-b").expect("other token");
        remove_endpoint(&dir, 51234, "token-a");
        assert_eq!(kit::read_endpoint_in(&dir), Some((51235, "token-b".into())));

        remove_endpoint(&dir, 51235, "token-b");
        assert_eq!(kit::read_endpoint_in(&dir), None);
        let _ = std::fs::remove_dir_all(dir);
    }
}
