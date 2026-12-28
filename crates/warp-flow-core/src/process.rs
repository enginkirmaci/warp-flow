//! Run an external command as its own process group with bounded capture.
//!
//! Gates and the merge queue's git commands are external binaries that may
//! spawn children of their own. A timeout has to reach the whole tree, and a
//! command that prints without limit must not fill memory or disk while it
//! runs. This module is the one path for both:
//!
//! - the command leads its own process group (a new group through
//!   `Command::process_group` on Unix, and a new process group on Windows), so
//!   a timeout starts with TERM to the group, waits a short grace, then KILLs
//!   the group;
//! - stdout and stderr are read by threads while the command runs into a
//!   bounded ring of the last `limit` bytes; nothing larger is retained;
//! - reader threads are waited on with a bounded timeout, so a daemonized
//!   grandchild that escaped the group and still holds the pipe cannot hold
//!   the caller open.
//!
//! On Unix a combined capture uses one socket pair shared by stdout and
//! stderr, so both streams keep the kernel's write order. On Windows the two
//! pipes are merged by arrival order on a best-effort basis.

use std::collections::VecDeque;
use std::fmt;
use std::io::{self, Read};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::{Arc, Mutex, mpsc};
use std::thread;
use std::time::{Duration, Instant};

/// How long writer threads are given to drain after the child is gone.
const DEFAULT_DRAIN_GRACE: Duration = Duration::from_millis(500);
/// How long a timed-out group gets between TERM and KILL.
const DEFAULT_TERM_GRACE: Duration = Duration::from_millis(250);
/// The default poll interval for the direct child's exit.
const DEFAULT_POLL_INTERVAL: Duration = Duration::from_millis(10);
/// How long the helper waits for a killed direct child to be reaped.
const REAP_TIMEOUT: Duration = Duration::from_secs(2);
/// How much output one reader reads before it pushes into the ring.
const READ_CHUNK: usize = 8 * 1024;

/// How [`run`] retains a command's output.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Capture {
    /// stdout and stderr are combined and only the last `limit` bytes kept.
    Combined {
        /// The maximum number of bytes retained.
        limit: usize,
    },
    /// stdout and stderr are kept separately, each only its last `limit` bytes.
    Separate {
        /// The maximum number of bytes retained per stream.
        limit: usize,
    },
}

/// Timing and capture limits for [`run`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct Options {
    /// How long the command may run before its group is terminated.
    pub timeout: Duration,
    /// How captured output is retained.
    pub capture: Capture,
    /// How often the direct child is checked for exit.
    pub poll_interval: Duration,
    /// How long the group gets between TERM and KILL.
    pub term_grace: Duration,
    /// How long reader threads are given to drain after the child exits.
    pub drain_grace: Duration,
}

impl Options {
    /// Options for `timeout` and `capture` with the default grace periods.
    pub(crate) fn new(timeout: Duration, capture: Capture) -> Self {
        Self {
            timeout,
            capture,
            poll_interval: DEFAULT_POLL_INTERVAL,
            term_grace: DEFAULT_TERM_GRACE,
            drain_grace: DEFAULT_DRAIN_GRACE,
        }
    }
}

/// What one run of the helper observed.
#[derive(Debug)]
pub(crate) struct Output {
    /// The direct child's exit status, or `None` when the timeout ended it.
    pub status: Option<ExitStatus>,
    /// Whether the timeout ended the run.
    pub timed_out: bool,
    /// How long the command ran before it exited or its timeout ended it.
    pub took: Duration,
    /// Retained stdout, or the combined streams for [`Capture::Combined`].
    pub stdout: Vec<u8>,
    /// Retained stderr; empty for [`Capture::Combined`].
    pub stderr: Vec<u8>,
    /// Whether any stream produced more bytes than its limit.
    pub truncated: bool,
}

/// Why the helper could not run the command.
#[derive(Debug)]
pub(crate) enum Failure {
    /// The command could not be started, or its capture could not be prepared.
    Spawn(io::Error),
    /// The direct child could not be waited on.
    Wait(io::Error),
}

impl Failure {
    /// The underlying I/O error.
    pub(crate) fn source(&self) -> &io::Error {
        match self {
            Self::Spawn(error) | Self::Wait(error) => error,
        }
    }
}

impl fmt::Display for Failure {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(formatter, "{}", self.source())
    }
}

/// A ring that keeps only the last `limit` bytes of what it is given, plus
/// the total number of bytes seen so the caller can tell truncation.
struct Bounded {
    limit: usize,
    chunks: VecDeque<Vec<u8>>,
    kept: usize,
    total: u64,
}

impl Bounded {
    fn new(limit: usize) -> Self {
        Self {
            limit,
            chunks: VecDeque::new(),
            kept: 0,
            total: 0,
        }
    }

    fn push(&mut self, bytes: &[u8]) {
        self.total = self.total.saturating_add(bytes.len() as u64);
        if self.limit == 0 {
            return;
        }
        if bytes.len() >= self.limit {
            self.chunks.clear();
            let start = bytes.len() - self.limit;
            self.chunks.push_back(bytes[start..].to_vec());
            self.kept = self.limit;
            return;
        }
        self.chunks.push_back(bytes.to_vec());
        self.kept += bytes.len();
        while self.kept > self.limit {
            let excess = self.kept - self.limit;
            let front = self.chunks.front().map_or(0, Vec::len);
            if front <= excess {
                self.chunks.pop_front();
                self.kept -= front;
            } else {
                if let Some(chunk) = self.chunks.front_mut() {
                    chunk.drain(..excess);
                }
                self.kept -= excess;
            }
        }
    }

    fn bytes(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(self.kept);
        for chunk in &self.chunks {
            out.extend_from_slice(chunk);
        }
        out
    }

    fn truncated(&self) -> bool {
        self.total > self.limit as u64
    }
}

/// Where one reader thread pushes the bytes it read.
#[derive(Clone)]
enum Sink {
    Combined(Arc<Mutex<Bounded>>),
    Stdout(Arc<Mutex<Bounded>>),
    Stderr(Arc<Mutex<Bounded>>),
}

impl Sink {
    fn push(&self, bytes: &[u8]) {
        let buffer = match self {
            Self::Combined(buffer) | Self::Stdout(buffer) | Self::Stderr(buffer) => buffer,
        };
        let mut buffer = buffer
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        buffer.push(bytes);
    }
}

/// Run `command` in its own process group, bounding the bytes captured.
///
/// The command's stdin is connected to nothing and stdout/stderr are captured
/// according to `options.capture`. The timeout is measured from just before
/// spawning. On timeout the group is sent TERM, given `options.term_grace`,
/// then sent KILL; the returned status is `None` and `timed_out` is true.
/// Reader threads are waited on for at most `options.drain_grace`; a thread
/// still blocked on a pipe a surviving grandchild holds is detached.
///
/// # Errors
///
/// Returns [`Failure::Spawn`] when the command or its capture cannot be set
/// up, and [`Failure::Wait`] when waiting on the direct child fails.
pub(crate) fn run(mut command: Command, options: Options) -> Result<Output, Failure> {
    command.stdin(Stdio::null());
    #[cfg(unix)]
    let mut unix_combined: Option<std::os::unix::net::UnixStream> = None;
    match options.capture {
        Capture::Combined { .. } => {
            #[cfg(unix)]
            {
                use std::os::fd::OwnedFd;

                // One socket pair for both streams keeps the kernel's write
                // order between stdout and stderr, unlike two pipes merged by
                // reader scheduling.
                let (writer, reader) =
                    std::os::unix::net::UnixStream::pair().map_err(Failure::Spawn)?;
                let writer: OwnedFd = writer.into();
                let second = writer.try_clone().map_err(Failure::Spawn)?;
                command.stdout(Stdio::from(writer));
                command.stderr(Stdio::from(second));
                unix_combined = Some(reader);
            }
            #[cfg(not(unix))]
            {
                command.stdout(Stdio::piped()).stderr(Stdio::piped());
            }
        }
        Capture::Separate { .. } => {
            command.stdout(Stdio::piped()).stderr(Stdio::piped());
        }
    }
    configure_group(&mut command);
    let started = Instant::now();
    let mut child = command.spawn().map_err(Failure::Spawn)?;
    // Drop the command so the parent's copies of the child's stdout/stderr
    // descriptors are closed; otherwise a socket-pair capture never reaches
    // EOF after the child exits.
    drop(command);

    let (done, done_rx) = mpsc::channel::<()>();
    let mut readers: Vec<thread::JoinHandle<()>> = Vec::new();
    let mut combined_shared: Option<Arc<Mutex<Bounded>>> = None;
    let mut separate_out: Option<Arc<Mutex<Bounded>>> = None;
    let mut separate_err: Option<Arc<Mutex<Bounded>>> = None;
    match options.capture {
        Capture::Combined { limit } => {
            let shared = Arc::new(Mutex::new(Bounded::new(limit)));
            combined_shared = Some(shared.clone());
            #[cfg(unix)]
            {
                let Some(reader) = unix_combined.take() else {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err(Failure::Spawn(io::Error::other(
                        "combined capture was not created",
                    )));
                };
                readers.push(spawn_reader(reader, Sink::Combined(shared), done.clone()));
            }
            #[cfg(not(unix))]
            {
                let (Some(stdout), Some(stderr)) = (child.stdout.take(), child.stderr.take())
                else {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err(Failure::Spawn(io::Error::other(
                        "captured command produced no pipes",
                    )));
                };
                readers.push(spawn_reader(
                    stdout,
                    Sink::Combined(shared.clone()),
                    done.clone(),
                ));
                readers.push(spawn_reader(stderr, Sink::Combined(shared), done.clone()));
            }
        }
        Capture::Separate { limit } => {
            let out = Arc::new(Mutex::new(Bounded::new(limit)));
            let err = Arc::new(Mutex::new(Bounded::new(limit)));
            separate_out = Some(out.clone());
            separate_err = Some(err.clone());
            let (Some(stdout), Some(stderr)) = (child.stdout.take(), child.stderr.take()) else {
                let _ = child.kill();
                let _ = child.wait();
                return Err(Failure::Spawn(io::Error::other(
                    "captured command produced no pipes",
                )));
            };
            readers.push(spawn_reader(stdout, Sink::Stdout(out), done.clone()));
            readers.push(spawn_reader(stderr, Sink::Stderr(err), done.clone()));
        }
    }
    drop(done);

    let deadline = started.checked_add(options.timeout);
    let mut status = None;
    let mut timed_out = false;
    let mut wait_failure = None;
    loop {
        match child.try_wait() {
            Ok(Some(exit)) => {
                status = Some(exit);
                break;
            }
            Ok(None) => {}
            Err(error) => {
                wait_failure = Some(error);
                break;
            }
        }
        let now = Instant::now();
        if let Some(deadline) = deadline {
            if now >= deadline {
                timed_out = true;
                break;
            }
            thread::sleep(
                deadline
                    .saturating_duration_since(now)
                    .min(options.poll_interval),
            );
        } else {
            thread::sleep(options.poll_interval);
        }
    }

    if timed_out || wait_failure.is_some() {
        terminate_group(&mut child, options.term_grace, options.poll_interval);
    }
    let took = started.elapsed();

    wait_for_readers(readers, done_rx, options.drain_grace);

    if let Some(error) = wait_failure {
        return Err(Failure::Wait(error));
    }

    let (stdout, stderr, truncated) = match options.capture {
        Capture::Combined { .. } => {
            let (bytes, truncated) = snapshot(&combined_shared);
            (bytes, Vec::new(), truncated)
        }
        Capture::Separate { .. } => {
            let (out, out_truncated) = snapshot(&separate_out);
            let (err, err_truncated) = snapshot(&separate_err);
            (out, err, out_truncated || err_truncated)
        }
    };
    Ok(Output {
        status: if timed_out { None } else { status },
        timed_out,
        took,
        stdout,
        stderr,
        truncated,
    })
}

/// Wait up to `grace` for the reader threads to finish, joining only those
/// that finished and leaving any thread blocked on a surviving writer detached.
fn wait_for_readers(
    readers: Vec<thread::JoinHandle<()>>,
    done_rx: mpsc::Receiver<()>,
    grace: Duration,
) {
    let expected = readers.len();
    let deadline = Instant::now() + grace;
    let mut finished = 0;
    while finished < expected {
        let now = Instant::now();
        if now >= deadline {
            break;
        }
        match done_rx.recv_timeout(deadline - now) {
            Ok(()) => finished += 1,
            Err(_) => break,
        }
    }
    for handle in readers {
        if handle.is_finished() {
            let _ = handle.join();
        }
    }
}

fn snapshot(buffer: &Option<Arc<Mutex<Bounded>>>) -> (Vec<u8>, bool) {
    let Some(buffer) = buffer else {
        return (Vec::new(), false);
    };
    let buffer = buffer
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    (buffer.bytes(), buffer.truncated())
}

fn spawn_reader(
    mut pipe: impl Read + Send + 'static,
    sink: Sink,
    done: mpsc::Sender<()>,
) -> thread::JoinHandle<()> {
    thread::spawn(move || {
        let mut chunk = [0u8; READ_CHUNK];
        loop {
            match pipe.read(&mut chunk) {
                Ok(0) => break,
                Ok(read) => sink.push(&chunk[..read]),
                Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
                Err(_) => break,
            }
        }
        let _ = done.send(());
    })
}

/// Put the command in its own process group, so the timeout can signal it and
/// every descendant that stayed with it.
#[cfg(unix)]
fn configure_group(command: &mut Command) {
    use std::os::unix::process::CommandExt as _;

    // `process_group(0)` sets the child's process group to its own pid in the
    // child before exec (setpgid), which is the safe equivalent of `setsid`
    // for reaching the group with `kill -pid`.
    command.process_group(0);
}

/// Put the command in its own process group without a console window.
#[cfg(windows)]
fn configure_group(command: &mut Command) {
    use std::os::windows::process::CommandExt as _;

    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
    command.creation_flags(CREATE_NO_WINDOW | CREATE_NEW_PROCESS_GROUP);
}

/// Best effort on platforms without process groups.
#[cfg(not(any(unix, windows)))]
fn configure_group(_command: &mut Command) {}

/// Suppress the console window a GUI parent would otherwise open on Windows.
///
/// The one definition lives in `warpui-kit-platform::process`, shared by the
/// suite apps; the engine and the app both call that helper.
pub(crate) use warpui_kit_platform::process::hide_console;

/// Send TERM to the group, give it `grace`, then KILL the group and reap the
/// direct child with a bound.
#[cfg(unix)]
fn terminate_group(child: &mut Child, grace: Duration, poll: Duration) {
    let pid = child.id();
    signal_group(pid, "TERM");
    let grace_deadline = Instant::now() + grace;
    let mut reaped = false;
    loop {
        match child.try_wait() {
            Ok(Some(_)) => {
                reaped = true;
                break;
            }
            Ok(None) => {}
            Err(_) => break,
        }
        let now = Instant::now();
        if now >= grace_deadline {
            break;
        }
        thread::sleep(grace_deadline.saturating_duration_since(now).min(poll));
    }
    // KILL the group even after the direct child exited on TERM: a descendant
    // may still be alive in the group and holding the capture open.
    signal_group(pid, "KILL");
    if !reaped {
        reap_child(child);
    }
}

/// Signal every process in the group led by `pid`.
#[cfg(unix)]
fn signal_group(pid: u32, signal: &str) {
    let _ = Command::new("sh")
        .arg("-c")
        .arg(format!("kill -s {signal} -- -{pid}"))
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
}

/// Ask Windows to end the tree; `/F` forces it after the grace period.
#[cfg(windows)]
fn terminate_group(child: &mut Child, grace: Duration, poll: Duration) {
    let pid = child.id();
    taskkill_tree(pid, false);
    let grace_deadline = Instant::now() + grace;
    let mut reaped = false;
    loop {
        match child.try_wait() {
            Ok(Some(_)) => {
                reaped = true;
                break;
            }
            Ok(None) => {}
            Err(_) => break,
        }
        let now = Instant::now();
        if now >= grace_deadline {
            break;
        }
        thread::sleep(grace_deadline.saturating_duration_since(now).min(poll));
    }
    taskkill_tree(pid, true);
    if !reaped {
        let _ = child.kill();
        reap_child(child);
    }
}

/// `taskkill /T` on the child's tree, with `/F` for the forced pass.
#[cfg(windows)]
fn taskkill_tree(pid: u32, force: bool) {
    let mut command = Command::new("taskkill");
    command.arg("/T").arg("/PID").arg(pid.to_string());
    if force {
        command.arg("/F");
    }
    hide_console(&mut command);
    command
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    let _ = command.status();
}

/// Fallback termination on platforms without process groups.
#[cfg(not(any(unix, windows)))]
fn terminate_group(child: &mut Child, _grace: Duration, _poll: Duration) {
    let _ = child.kill();
    let _ = child.wait();
}

/// Wait a bounded time for a killed direct child to be reaped.
fn reap_child(child: &mut Child) {
    let deadline = Instant::now() + REAP_TIMEOUT;
    loop {
        match child.try_wait() {
            Ok(Some(_)) | Err(_) => return,
            Ok(None) if Instant::now() < deadline => {
                thread::sleep(Duration::from_millis(5));
            }
            Ok(None) => {
                let _ = child.kill();
                let _ = child.try_wait();
                return;
            }
        }
    }
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;
    use crate::test_support::TempDir;

    fn shell(command: &str) -> Command {
        let mut command_line = Command::new("sh");
        command_line.arg("-c").arg(command);
        command_line
    }

    fn options(timeout_ms: u64, capture: Capture) -> Options {
        Options::new(Duration::from_millis(timeout_ms), capture)
    }

    #[test]
    fn a_noisy_command_retains_only_the_last_bytes() {
        let output = run(
            shell(
                "printf 'FIRST\\n'; \
                 yes 'padding padding padding padding padding padding padding' | head -c 400000; \
                 printf '\\nLAST\\n'",
            ),
            options(10_000, Capture::Combined { limit: 4096 }),
        )
        .expect("run");
        assert!(
            output.status.is_some_and(|status| status.success()),
            "{:?}",
            output.status
        );
        assert!(output.truncated, "the output was larger than the capture");
        assert!(
            output.stdout.len() <= 4096,
            "captured {} bytes",
            output.stdout.len()
        );
        let text = String::from_utf8_lossy(&output.stdout);
        assert!(!text.contains("FIRST"), "the head was dropped: {text:?}");
        assert!(
            text.ends_with("LAST\n"),
            "the end is kept: {:?}",
            &text[text.len().saturating_sub(32)..]
        );
    }

    #[test]
    fn separate_capture_keeps_the_two_streams_apart() {
        let output = run(
            shell("echo out; echo err >&2"),
            options(5_000, Capture::Separate { limit: 1024 }),
        )
        .expect("run");
        assert_eq!(String::from_utf8_lossy(&output.stdout).trim(), "out");
        assert_eq!(String::from_utf8_lossy(&output.stderr).trim(), "err");
        assert!(!output.truncated);
    }

    #[test]
    fn a_timeout_kills_a_grandchild_in_the_group() {
        let dir = TempDir::new();
        let marker = dir.path().join("survived");
        let command = format!("(sleep 1.0; touch {}) & sleep 30", marker.display());
        let started = Instant::now();
        let output = run(
            shell(&command),
            options(250, Capture::Combined { limit: 1024 }),
        )
        .expect("run");
        assert!(output.timed_out, "the timeout ended the command");
        assert!(output.status.is_none(), "a timed-out command has no status");
        assert!(
            started.elapsed() < Duration::from_secs(3),
            "the helper took {:?}",
            started.elapsed()
        );
        thread::sleep(Duration::from_millis(1100));
        assert!(
            !marker.exists(),
            "the timeout left a grandchild alive to touch the marker"
        );
    }

    #[test]
    fn an_escaped_grandchild_holding_the_capture_does_not_hold_the_wait_open() {
        let dir = TempDir::new();
        let pidfile = dir.path().join("escaped.pid");
        let command = format!(
            "setsid sh -c 'echo $$ > {}; exec sleep 30' & sleep 30",
            pidfile.display()
        );
        let started = Instant::now();
        let output = run(
            shell(&command),
            options(250, Capture::Combined { limit: 1024 }),
        )
        .expect("run");
        let elapsed = started.elapsed();
        let escaped = std::fs::read_to_string(&pidfile)
            .ok()
            .map(|pid| pid.trim().to_owned());
        if let Some(pid) = escaped.as_deref() {
            let _ = Command::new("sh")
                .arg("-c")
                .arg(format!("kill -s KILL -- {pid}"))
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status();
        }
        assert!(output.timed_out, "the timeout ended the command");
        assert!(
            elapsed < Duration::from_secs(3),
            "a surviving grandchild held the wait open for {elapsed:?}"
        );
        assert!(
            escaped.is_some(),
            "setsid must have started the escaped grandchild"
        );
    }
}
