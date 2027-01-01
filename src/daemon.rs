//! Native detach/reattach daemon and thin terminal client over a local
//! `0600` Unix domain socket (zero extra crates).
//!
//! Architecture:
//! - Both the background daemon (`tangent __daemon`) and foreground mode
//!   (`tangent --no-daemon`) hold an exclusive `flock` (`instance.lock`) in
//!   `state_dir()` next to the saved channels so two processes can never race
//!   or overwrite each other's messages.
//! - The daemon owns `ChannelApp`, all running agent subprocesses, persistence,
//!   and a headless `RemoteBackend` wrapping `CrosstermBackend` in memory
//!   (never touching `/dev/tty` or sending cursor-position queries). When
//!   detached, rendering is skipped completely (0% render CPU) while
//!   `drain_runner()` and `tick()` keep streaming turns alive.
//! - Each attached client receives frames through a dedicated bounded writer
//!   thread with a socket write timeout; a stalled or half-open SSH client is
//!   disconnected cleanly instead of blocking the daemon loop.

use anyhow::{Context, Result, bail};
use ratatui::backend::{Backend, ClearType, CrosstermBackend, WindowSize};
use ratatui::buffer::Cell;
use ratatui::crossterm::event::{
    self, Event as TermEvent, KeyCode, KeyEvent, KeyEventKind, KeyEventState, KeyModifiers,
    MouseButton, MouseEvent, MouseEventKind,
};
use ratatui::layout::{Position, Size};
use serde::{Deserialize, Serialize};
use std::io::{self, Read, Write};
use std::net::Shutdown;
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::os::unix::io::AsRawFd;
use std::os::unix::net::{UnixListener, UnixStream};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, Ordering},
    mpsc::{self, Receiver, Sender, SyncSender, TrySendError},
};
use std::time::{Duration, Instant, UNIX_EPOCH};

const TAG_FRAME: u8 = 0x01;
const TAG_JSON: u8 = 0x02;
const MAX_FRAME_LEN: usize = 16 * 1024 * 1024;
const WRITER_QUEUE_CAP: usize = 16;
const CLIENT_WRITE_TIMEOUT: Duration = Duration::from_secs(2);

static DAEMON_SHUTDOWN: AtomicBool = AtomicBool::new(false);
static CLIENT_EXIT: AtomicBool = AtomicBool::new(false);
static CLIENT_SIGNALED: AtomicBool = AtomicBool::new(false);

extern "C" fn on_daemon_term(_sig: libc::c_int) {
    DAEMON_SHUTDOWN.store(true, Ordering::SeqCst);
}

extern "C" fn on_client_signal(_sig: libc::c_int) {
    CLIENT_SIGNALED.store(true, Ordering::SeqCst);
    CLIENT_EXIT.store(true, Ordering::SeqCst);
}

pub fn daemon_shutdown_requested() -> bool {
    DAEMON_SHUTDOWN.load(Ordering::SeqCst)
}

/// Directory for `daemon.sock`, `daemon.lock`, and `instance.lock`.
/// Always lives in `state_dir()` alongside saved channels so differing
/// `XDG_RUNTIME_DIR` values or systemd logout cleanup (`Linger=no`) can never
/// spawn a second instance against the same saved state.
pub fn socket_dir() -> Result<PathBuf> {
    crate::util::state_dir().context("cannot determine tangent state directory")
}

pub fn socket_path() -> Result<PathBuf> {
    Ok(socket_dir()?.join("daemon.sock"))
}

fn spawn_lock_path() -> Result<PathBuf> {
    Ok(socket_dir()?.join("daemon.lock"))
}

fn instance_lock_path() -> Result<PathBuf> {
    Ok(socket_dir()?.join("instance.lock"))
}

fn ensure_private_dir(dir: &Path) -> Result<()> {
    std::fs::create_dir_all(dir)
        .with_context(|| format!("creating state dir {}", dir.display()))?;
    let _ = std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700));
    Ok(())
}

/// Lifetime exclusive `flock` held by whichever tangent instance (daemon or
/// `--no-daemon`) owns the saved channels in `state_dir()`.
pub struct InstanceLock {
    _file: std::fs::File,
}

fn read_lock_pid(path: &Path) -> Option<u32> {
    std::fs::read_to_string(path)
        .ok()
        .and_then(|s| s.trim().parse::<u32>().ok())
}

/// Acquires the single-instance lock for `state_dir()` without blocking.
/// Fails with a clear message if another daemon or `--no-daemon` process owns
/// this state directory.
pub fn acquire_instance_lock(for_daemon: bool) -> Result<InstanceLock> {
    let dir = socket_dir()?;
    ensure_private_dir(&dir)?;
    let path = instance_lock_path()?;
    let mut file = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .mode(0o600)
        .open(&path)
        .with_context(|| format!("opening instance lock {}", path.display()))?;
    let rc = unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) };
    if rc != 0 {
        let err = io::Error::last_os_error();
        if err.kind() == io::ErrorKind::WouldBlock {
            let pid_note = read_lock_pid(&path)
                .map(|p| format!(" (pid {p})"))
                .unwrap_or_default();
            if for_daemon {
                bail!(
                    "another tangent instance{pid_note} is already running for {}",
                    dir.display()
                );
            } else {
                bail!(
                    "another tangent instance{pid_note} is already running for {} — run `tangent` to attach or `tangent kill-server` to stop it",
                    dir.display()
                );
            }
        }
        return Err(err).with_context(|| format!("locking {}", path.display()));
    }
    let _ = file.set_len(0);
    let _ = writeln!(file, "{}", std::process::id());
    let _ = file.flush();
    Ok(InstanceLock { _file: file })
}

/// Fingerprint of the running binary (`version:size:mtime`) so attaching with
/// a newly installed binary warns when the live daemon is on an older build.
pub fn build_fingerprint() -> String {
    let ver = env!("CARGO_PKG_VERSION");
    let Ok(exe) = crate::exe() else {
        return ver.to_string();
    };
    let Ok(meta) = std::fs::metadata(exe) else {
        return ver.to_string();
    };
    let mtime = meta
        .modified()
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_secs())
        .unwrap_or(0);
    format!("{ver}:{}:{mtime}", meta.len())
}

// ---------------------------------------------------------------------------
// Framed transport
// ---------------------------------------------------------------------------

fn write_raw_frame(w: &mut impl Write, tag: u8, payload: &[u8]) -> io::Result<()> {
    let len = payload.len() + 1;
    if len > MAX_FRAME_LEN {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "frame exceeds max size",
        ));
    }
    w.write_all(&(len as u32).to_be_bytes())?;
    w.write_all(&[tag])?;
    w.write_all(payload)?;
    w.flush()
}

pub(crate) fn read_raw_frame(r: &mut impl Read) -> io::Result<(u8, Vec<u8>)> {
    let mut hdr = [0u8; 4];
    r.read_exact(&mut hdr)?;
    let len = u32::from_be_bytes(hdr) as usize;
    if len == 0 || len > MAX_FRAME_LEN {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("invalid frame length {len}"),
        ));
    }
    let mut tag = [0u8; 1];
    r.read_exact(&mut tag)?;
    let mut buf = vec![0u8; len - 1];
    r.read_exact(&mut buf)?;
    Ok((tag[0], buf))
}

pub fn write_json_frame<T: Serialize>(w: &mut impl Write, msg: &T) -> io::Result<()> {
    let bytes = serde_json::to_vec(msg)
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e.to_string()))?;
    write_raw_frame(w, TAG_JSON, &bytes)
}

pub fn write_ansi_frame(w: &mut impl Write, ansi: &[u8]) -> io::Result<()> {
    write_raw_frame(w, TAG_FRAME, ansi)
}

// ---------------------------------------------------------------------------
// Wire messages
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "k", content = "v", rename_all = "snake_case")]
pub enum WireKeyCode {
    Backspace,
    Enter,
    Left,
    Right,
    Up,
    Down,
    Home,
    End,
    PageUp,
    PageDown,
    Tab,
    BackTab,
    Delete,
    Insert,
    F(u8),
    Char(char),
    Null,
    Esc,
}

impl WireKeyCode {
    fn from_crossterm(c: KeyCode) -> Option<Self> {
        Some(match c {
            KeyCode::Backspace => Self::Backspace,
            KeyCode::Enter => Self::Enter,
            KeyCode::Left => Self::Left,
            KeyCode::Right => Self::Right,
            KeyCode::Up => Self::Up,
            KeyCode::Down => Self::Down,
            KeyCode::Home => Self::Home,
            KeyCode::End => Self::End,
            KeyCode::PageUp => Self::PageUp,
            KeyCode::PageDown => Self::PageDown,
            KeyCode::Tab => Self::Tab,
            KeyCode::BackTab => Self::BackTab,
            KeyCode::Delete => Self::Delete,
            KeyCode::Insert => Self::Insert,
            KeyCode::F(n) => Self::F(n),
            KeyCode::Char(ch) => Self::Char(ch),
            KeyCode::Null => Self::Null,
            KeyCode::Esc => Self::Esc,
            _ => return None,
        })
    }

    fn to_crossterm(&self) -> KeyCode {
        match *self {
            Self::Backspace => KeyCode::Backspace,
            Self::Enter => KeyCode::Enter,
            Self::Left => KeyCode::Left,
            Self::Right => KeyCode::Right,
            Self::Up => KeyCode::Up,
            Self::Down => KeyCode::Down,
            Self::Home => KeyCode::Home,
            Self::End => KeyCode::End,
            Self::PageUp => KeyCode::PageUp,
            Self::PageDown => KeyCode::PageDown,
            Self::Tab => KeyCode::Tab,
            Self::BackTab => KeyCode::BackTab,
            Self::Delete => KeyCode::Delete,
            Self::Insert => KeyCode::Insert,
            Self::F(n) => KeyCode::F(n),
            Self::Char(ch) => KeyCode::Char(ch),
            Self::Null => KeyCode::Null,
            Self::Esc => KeyCode::Esc,
        }
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum WireMouseButton {
    Left,
    Right,
    Middle,
}

impl From<MouseButton> for WireMouseButton {
    fn from(b: MouseButton) -> Self {
        match b {
            MouseButton::Left => Self::Left,
            MouseButton::Right => Self::Right,
            MouseButton::Middle => Self::Middle,
        }
    }
}

impl From<WireMouseButton> for MouseButton {
    fn from(b: WireMouseButton) -> Self {
        match b {
            WireMouseButton::Left => MouseButton::Left,
            WireMouseButton::Right => MouseButton::Right,
            WireMouseButton::Middle => MouseButton::Middle,
        }
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "k", content = "b", rename_all = "snake_case")]
pub enum WireMouseKind {
    Down(WireMouseButton),
    Up(WireMouseButton),
    Drag(WireMouseButton),
    Moved,
    ScrollDown,
    ScrollUp,
    ScrollLeft,
    ScrollRight,
}

impl From<MouseEventKind> for WireMouseKind {
    fn from(k: MouseEventKind) -> Self {
        match k {
            MouseEventKind::Down(b) => Self::Down(b.into()),
            MouseEventKind::Up(b) => Self::Up(b.into()),
            MouseEventKind::Drag(b) => Self::Drag(b.into()),
            MouseEventKind::Moved => Self::Moved,
            MouseEventKind::ScrollDown => Self::ScrollDown,
            MouseEventKind::ScrollUp => Self::ScrollUp,
            MouseEventKind::ScrollLeft => Self::ScrollLeft,
            MouseEventKind::ScrollRight => Self::ScrollRight,
        }
    }
}

impl From<WireMouseKind> for MouseEventKind {
    fn from(k: WireMouseKind) -> Self {
        match k {
            WireMouseKind::Down(b) => MouseEventKind::Down(b.into()),
            WireMouseKind::Up(b) => MouseEventKind::Up(b.into()),
            WireMouseKind::Drag(b) => MouseEventKind::Drag(b.into()),
            WireMouseKind::Moved => MouseEventKind::Moved,
            WireMouseKind::ScrollDown => MouseEventKind::ScrollDown,
            WireMouseKind::ScrollUp => MouseEventKind::ScrollUp,
            WireMouseKind::ScrollLeft => MouseEventKind::ScrollLeft,
            WireMouseKind::ScrollRight => MouseEventKind::ScrollRight,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ClientMsg {
    Attach {
        cols: u16,
        rows: u16,
        build_id: String,
        resume: Option<String>,
    },
    Ping,
    KillServer,
    Resize {
        cols: u16,
        rows: u16,
    },
    Key {
        code: WireKeyCode,
        modifiers: u8,
        kind: u8,
    },
    Mouse {
        kind: WireMouseKind,
        column: u16,
        row: u16,
        modifiers: u8,
    },
    Paste {
        text: String,
    },
    OpenDone {
        message: String,
        ok: bool,
        cols: u16,
        rows: u16,
    },
}

impl ClientMsg {
    pub fn from_term_event(ev: TermEvent) -> Option<Self> {
        match ev {
            TermEvent::Key(k) => Some(Self::Key {
                code: WireKeyCode::from_crossterm(k.code)?,
                modifiers: k.modifiers.bits(),
                kind: match k.kind {
                    KeyEventKind::Press => 0,
                    KeyEventKind::Repeat => 1,
                    KeyEventKind::Release => 2,
                },
            }),
            TermEvent::Mouse(m) => Some(Self::Mouse {
                kind: m.kind.into(),
                column: m.column,
                row: m.row,
                modifiers: m.modifiers.bits(),
            }),
            TermEvent::Paste(text) => Some(Self::Paste { text }),
            TermEvent::Resize(cols, rows) => Some(Self::Resize { cols, rows }),
            _ => None,
        }
    }

    pub fn to_term_event(&self) -> Option<TermEvent> {
        match self {
            Self::Key {
                code,
                modifiers,
                kind,
            } => Some(TermEvent::Key(KeyEvent {
                code: code.to_crossterm(),
                modifiers: KeyModifiers::from_bits_truncate(*modifiers),
                kind: match kind {
                    1 => KeyEventKind::Repeat,
                    2 => KeyEventKind::Release,
                    _ => KeyEventKind::Press,
                },
                state: KeyEventState::NONE,
            })),
            Self::Mouse {
                kind,
                column,
                row,
                modifiers,
            } => Some(TermEvent::Mouse(MouseEvent {
                kind: (*kind).into(),
                column: *column,
                row: *row,
                modifiers: KeyModifiers::from_bits_truncate(*modifiers),
            })),
            Self::Paste { text } => Some(TermEvent::Paste(text.clone())),
            Self::Resize { cols, rows } => Some(TermEvent::Resize(*cols, *rows)),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ServerMsg {
    Pong {
        build_id: String,
        pid: u32,
    },
    OpenNative {
        member: String,
        prog: String,
        args: Vec<String>,
        cwd: String,
    },
    /// Put `text` on the clipboard of the computer the client runs on.
    Copy {
        text: String,
    },
    Detached {
        reason: String,
    },
    /// The server has saved and is exiting; `error` says what it couldn't save.
    Shutdown {
        error: Option<String>,
    },
}

// ---------------------------------------------------------------------------
// Non-blocking per-client writer thread
// ---------------------------------------------------------------------------

enum OutboundFrame {
    Ansi(Vec<u8>),
    Json(ServerMsg),
    /// Send a final control message and immediately shut down the socket.
    FinalJson(ServerMsg),
}

/// Bounded non-blocking handle to a dedicated per-client socket writer thread.
/// The daemon event loop never blocks on slow or frozen terminals: if the
/// queue fills or a timed write fails, the client socket is shut down cleanly.
pub struct ClientWriter {
    tx: SyncSender<OutboundFrame>,
    raw: UnixStream,
    /// Disconnects once the writer thread has sent its last frame.
    done: Receiver<()>,
}

impl ClientWriter {
    pub fn spawn(stream: UnixStream) -> io::Result<Self> {
        let raw = stream.try_clone()?;
        let _ = stream.set_write_timeout(Some(CLIENT_WRITE_TIMEOUT));
        let (tx, rx) = mpsc::sync_channel::<OutboundFrame>(WRITER_QUEUE_CAP);
        let (done_tx, done) = mpsc::channel::<()>();
        std::thread::spawn(move || {
            let _done = done_tx;
            let mut s = stream;
            while let Ok(frame) = rx.recv() {
                let (res, close_after) = match frame {
                    OutboundFrame::Ansi(bytes) => (write_ansi_frame(&mut s, &bytes), false),
                    OutboundFrame::Json(msg) => (write_json_frame(&mut s, &msg), false),
                    OutboundFrame::FinalJson(msg) => (write_json_frame(&mut s, &msg), true),
                };
                if res.is_err() || close_after {
                    let _ = s.shutdown(Shutdown::Both);
                    break;
                }
            }
        });
        Ok(Self { tx, raw, done })
    }

    pub fn send_ansi(&self, bytes: Vec<u8>) -> bool {
        match self.tx.try_send(OutboundFrame::Ansi(bytes)) {
            Ok(()) => true,
            Err(TrySendError::Full(_)) | Err(TrySendError::Disconnected(_)) => {
                self.force_close();
                false
            }
        }
    }

    pub fn send_json(&self, msg: ServerMsg) -> bool {
        match self.tx.try_send(OutboundFrame::Json(msg)) {
            Ok(()) => true,
            Err(TrySendError::Full(_)) | Err(TrySendError::Disconnected(_)) => {
                self.force_close();
                false
            }
        }
    }

    /// Final notice before the process exits: waits for it to be sent, but
    /// never longer than a frozen client may take.
    pub fn finish_and_wait(self, msg: ServerMsg) {
        if self.tx.try_send(OutboundFrame::FinalJson(msg)).is_err() {
            return self.force_close();
        }
        let _ = self.done.recv_timeout(CLIENT_WRITE_TIMEOUT);
    }

    /// Best-effort final notice (e.g. `Detached`), then closes the socket
    /// without ever blocking the daemon loop.
    pub fn finish_with(self, msg: ServerMsg) {
        if self.tx.try_send(OutboundFrame::FinalJson(msg)).is_err() {
            self.force_close();
        }
    }

    pub fn force_close(&self) {
        let _ = self.raw.shutdown(Shutdown::Both);
    }
}

// ---------------------------------------------------------------------------
// Headless ratatui backend (in-memory CrosstermBackend<SharedBuf>)
// ---------------------------------------------------------------------------

#[derive(Clone, Default)]
struct SharedBuf(Arc<Mutex<Vec<u8>>>);

impl Write for SharedBuf {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let mut guard = self
            .0
            .lock()
            .map_err(|_| io::Error::other("buffer lock poisoned"))?;
        guard.extend_from_slice(buf);
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// `ratatui` backend that renders ANSI sequences into an in-memory buffer
/// using explicit `(cols, rows)` dimensions from the attached client, never
/// touching `/dev/tty` or sending cursor-position queries (`ESC[6n]`).
pub struct RemoteBackend {
    inner: CrosstermBackend<SharedBuf>,
    buf: SharedBuf,
    size: Size,
    cursor: Position,
}

impl RemoteBackend {
    pub fn new(cols: u16, rows: u16) -> Self {
        let buf = SharedBuf(Arc::new(Mutex::new(Vec::with_capacity(8192))));
        Self {
            inner: CrosstermBackend::new(buf.clone()),
            buf,
            size: Size::new(cols.max(1), rows.max(1)),
            cursor: Position::ORIGIN,
        }
    }

    pub fn set_size(&mut self, cols: u16, rows: u16) {
        self.size = Size::new(cols.max(1), rows.max(1));
    }

    pub fn take_bytes(&mut self) -> Vec<u8> {
        self.buf
            .0
            .lock()
            .map(|mut g| std::mem::take(&mut *g))
            .unwrap_or_default()
    }
}

impl Backend for RemoteBackend {
    type Error = io::Error;

    fn draw<'a, I>(&mut self, content: I) -> io::Result<()>
    where
        I: Iterator<Item = (u16, u16, &'a Cell)>,
    {
        self.inner.draw(content)
    }

    fn append_lines(&mut self, n: u16) -> io::Result<()> {
        self.inner.append_lines(n)
    }

    fn hide_cursor(&mut self) -> io::Result<()> {
        self.inner.hide_cursor()
    }

    fn show_cursor(&mut self) -> io::Result<()> {
        self.inner.show_cursor()
    }

    fn get_cursor_position(&mut self) -> io::Result<Position> {
        Ok(self.cursor)
    }

    fn set_cursor_position<P: Into<Position>>(&mut self, position: P) -> io::Result<()> {
        let p = position.into();
        self.cursor = p;
        self.inner.set_cursor_position(p)
    }

    fn clear(&mut self) -> io::Result<()> {
        self.inner.clear()
    }

    fn clear_region(&mut self, clear_type: ClearType) -> io::Result<()> {
        self.inner.clear_region(clear_type)
    }

    fn size(&self) -> io::Result<Size> {
        Ok(self.size)
    }

    fn window_size(&mut self) -> io::Result<WindowSize> {
        Ok(WindowSize {
            columns_rows: self.size,
            pixels: Size::ZERO,
        })
    }

    fn flush(&mut self) -> io::Result<()> {
        Backend::flush(&mut self.inner)
    }
}

// ---------------------------------------------------------------------------
// Daemon server plumbing
// ---------------------------------------------------------------------------

pub enum DaemonInput {
    Attach {
        client_id: u64,
        writer: ClientWriter,
        cols: u16,
        rows: u16,
        build_id: String,
        resume: Option<String>,
    },
    Client {
        client_id: u64,
        msg: ClientMsg,
    },
    Disconnect {
        client_id: u64,
    },
    KillServer,
}

/// Holds both the daemon's `instance.lock` and removes `daemon.sock` on drop.
pub struct DaemonGuard {
    _instance_lock: InstanceLock,
    sock_path: PathBuf,
}

impl Drop for DaemonGuard {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.sock_path);
    }
}

/// Installs daemon signal handlers (`SIGHUP`/`SIGPIPE` ignored, `SIGTERM`/`SIGINT`
/// trigger graceful shutdown), acquires `instance.lock`, and binds the `0600`
/// Unix listener in `state_dir()`.
pub fn start_daemon_listener() -> Result<(DaemonGuard, Receiver<DaemonInput>)> {
    DAEMON_SHUTDOWN.store(false, Ordering::SeqCst);
    unsafe {
        libc::signal(libc::SIGHUP, libc::SIG_IGN);
        libc::signal(libc::SIGPIPE, libc::SIG_IGN);
        libc::signal(
            libc::SIGTERM,
            on_daemon_term as *const () as libc::sighandler_t,
        );
        libc::signal(
            libc::SIGINT,
            on_daemon_term as *const () as libc::sighandler_t,
        );
    }

    let instance_lock = acquire_instance_lock(true)?;
    let path = socket_path()?;
    if path.exists() {
        let _ = std::fs::remove_file(&path);
    }

    let listener = UnixListener::bind(&path)
        .with_context(|| format!("binding daemon socket at {}", path.display()))?;
    let _ = std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600));

    let (tx, rx) = mpsc::channel::<DaemonInput>();
    let build_id = build_fingerprint();
    let pid = std::process::id();

    std::thread::spawn(move || {
        let mut next_client_id: u64 = 1;
        for stream in listener.incoming() {
            let Ok(stream) = stream else {
                continue;
            };
            let client_id = next_client_id;
            next_client_id = next_client_id.wrapping_add(1);
            let tx_c = tx.clone();
            let bid = build_id.clone();
            std::thread::spawn(move || {
                handle_connection(stream, client_id, bid, pid, tx_c);
            });
        }
    });

    Ok((
        DaemonGuard {
            _instance_lock: instance_lock,
            sock_path: path,
        },
        rx,
    ))
}

fn handle_connection(
    mut stream: UnixStream,
    client_id: u64,
    daemon_build_id: String,
    daemon_pid: u32,
    tx: Sender<DaemonInput>,
) {
    let Ok((TAG_JSON, payload)) = read_raw_frame(&mut stream) else {
        return;
    };
    let Ok(first) = serde_json::from_slice::<ClientMsg>(&payload) else {
        return;
    };
    match first {
        ClientMsg::Ping => {
            let _ = write_json_frame(
                &mut stream,
                &ServerMsg::Pong {
                    build_id: daemon_build_id,
                    pid: daemon_pid,
                },
            );
        }
        ClientMsg::KillServer => {
            let _ = write_json_frame(
                &mut stream,
                &ServerMsg::Pong {
                    build_id: daemon_build_id,
                    pid: daemon_pid,
                },
            );
            let _ = tx.send(DaemonInput::KillServer);
        }
        ClientMsg::Attach {
            cols,
            rows,
            build_id,
            resume,
        } => {
            let Ok(writer_stream) = stream.try_clone() else {
                return;
            };
            let Ok(writer) = ClientWriter::spawn(writer_stream) else {
                return;
            };
            if tx
                .send(DaemonInput::Attach {
                    client_id,
                    writer,
                    cols,
                    rows,
                    build_id,
                    resume,
                })
                .is_err()
            {
                return;
            }
            while let Ok((tag, buf)) = read_raw_frame(&mut stream) {
                if tag != TAG_JSON {
                    continue;
                }
                let Ok(msg) = serde_json::from_slice::<ClientMsg>(&buf) else {
                    continue;
                };
                if tx.send(DaemonInput::Client { client_id, msg }).is_err() {
                    break;
                }
            }
            let _ = tx.send(DaemonInput::Disconnect { client_id });
        }
        _ => {}
    }
}

// ---------------------------------------------------------------------------
// Thin client + daemon spawning + `kill-server`
// ---------------------------------------------------------------------------

fn acquire_spawn_lock() -> Result<std::fs::File> {
    let dir = socket_dir()?;
    ensure_private_dir(&dir)?;
    let lp = spawn_lock_path()?;
    let file = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .mode(0o600)
        .open(&lp)
        .with_context(|| format!("opening daemon lock {}", lp.display()))?;
    let rc = unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX) };
    if rc != 0 {
        return Err(io::Error::last_os_error())
            .with_context(|| format!("locking {}", lp.display()));
    }
    Ok(file)
}

fn spawn_detached_daemon(resume: Option<&str>) -> Result<std::process::Child> {
    let exe = crate::exe()?;
    let dir = socket_dir()?;
    ensure_private_dir(&dir)?;
    let log_file = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .mode(0o600)
        .open(dir.join("daemon.log"))
        .ok();
    let stderr_stdio = log_file.map(Stdio::from).unwrap_or_else(Stdio::null);

    let mut cmd = Command::new(exe);
    cmd.arg("__daemon");
    if let Some(id) = resume {
        cmd.args(["--resume", id]);
    }
    cmd.stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(stderr_stdio);
    unsafe {
        cmd.pre_exec(|| {
            if libc::setsid() == -1 {
                return Err(io::Error::last_os_error());
            }
            Ok(())
        });
    }
    cmd.spawn().context("spawning tangent daemon")
}

fn connect_or_spawn(resume: Option<&str>) -> Result<UnixStream> {
    let path = socket_path()?;
    if let Ok(stream) = UnixStream::connect(&path) {
        return Ok(stream);
    }
    let _lock = acquire_spawn_lock()?;
    if let Ok(stream) = UnixStream::connect(&path) {
        return Ok(stream);
    }
    // Fail fast with a clear message if a foreground `--no-daemon` process
    // currently holds `instance.lock` on this state directory.
    {
        let _probe = acquire_instance_lock(false)?;
    }
    let mut child = spawn_detached_daemon(resume)?;
    let deadline = Instant::now() + Duration::from_secs(5);
    while Instant::now() < deadline {
        if let Ok(stream) = UnixStream::connect(&path) {
            return Ok(stream);
        }
        if let Ok(Some(st)) = child.try_wait() {
            bail!(
                "tangent daemon exited during startup ({st}); check {}",
                socket_dir()?.join("daemon.log").display()
            );
        }
        std::thread::sleep(Duration::from_millis(25));
    }
    bail!(
        "timed out waiting for tangent daemon socket at {}",
        path.display()
    )
}

fn pid_is_alive(pid: u32) -> bool {
    let rc = unsafe { libc::kill(pid as i32, 0) };
    if rc == 0 {
        return true;
    }
    io::Error::last_os_error().raw_os_error() == Some(libc::EPERM)
}

/// Stops any running tangent daemon cleanly (`tangent kill-server`) and
/// verifies that the server process actually exits before reporting success.
pub fn kill_server() -> Result<i32> {
    let path = socket_path()?;
    let mut stream = match UnixStream::connect(&path) {
        Ok(s) => s,
        Err(_) => {
            if path.exists() {
                let _ = std::fs::remove_file(&path);
            }
            println!("No tangent server running.");
            return Ok(0);
        }
    };
    let _ = stream.set_read_timeout(Some(Duration::from_secs(3)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(3)));
    write_json_frame(&mut stream, &ClientMsg::KillServer)?;
    let pid =
        match read_raw_frame(&mut stream) {
            Ok((TAG_JSON, buf)) => serde_json::from_slice::<ServerMsg>(&buf)
                .ok()
                .and_then(|m| match m {
                    ServerMsg::Pong { pid, .. } => Some(pid),
                    _ => None,
                }),
            _ => None,
        };
    drop(stream);

    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let sock_gone = UnixStream::connect(&path).is_err();
        let proc_gone = pid.is_none_or(|p| !pid_is_alive(p));
        if sock_gone && proc_gone {
            match pid {
                Some(p) => println!("Stopped tangent server (pid {p})."),
                None => println!("Stopped tangent server."),
            }
            return Ok(0);
        }
        if Instant::now() >= deadline {
            match pid {
                Some(p) => bail!("timed out waiting for tangent server (pid {p}) to exit"),
                None => bail!("timed out waiting for tangent server to exit"),
            }
        }
        std::thread::sleep(Duration::from_millis(30));
    }
}

struct OpenNativeRequest {
    member: String,
    prog: String,
    args: Vec<String>,
    cwd: String,
    done: Sender<()>,
}

/// Attaches the current terminal to the running tangent daemon (auto-spawning
/// it if needed), forwarding input up and rendered ANSI frames down.
fn install_sig(sig: libc::c_int, handler: libc::sighandler_t) {
    unsafe {
        let mut sa: libc::sigaction = std::mem::zeroed();
        sa.sa_sigaction = handler;
        sa.sa_flags = 0; // No SA_RESTART so poll() wakes immediately on signal.
        libc::sigemptyset(&mut sa.sa_mask);
        libc::sigaction(sig, &sa, std::ptr::null_mut());
    }
}

pub fn run_client(resume: Option<String>) -> Result<i32> {
    CLIENT_EXIT.store(false, Ordering::SeqCst);
    CLIENT_SIGNALED.store(false, Ordering::SeqCst);
    unsafe {
        libc::signal(libc::SIGPIPE, libc::SIG_IGN);
    }
    install_sig(
        libc::SIGHUP,
        on_client_signal as *const () as libc::sighandler_t,
    );
    install_sig(
        libc::SIGTERM,
        on_client_signal as *const () as libc::sighandler_t,
    );

    let stream = connect_or_spawn(resume.as_deref())?;
    let mut reader = stream.try_clone().context("cloning client socket")?;
    let writer = Arc::new(Mutex::new(stream));

    crate::channel::enter_terminal()?;
    let _restore = crate::channel::TerminalRestore;
    let default_hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        crate::channel::restore_terminal();
        default_hook(info);
    }));

    let (mut last_cols, mut last_rows) = ratatui::crossterm::terminal::size().unwrap_or((120, 36));
    {
        let mut w = writer.lock().unwrap();
        write_json_frame(
            &mut *w,
            &ClientMsg::Attach {
                cols: last_cols,
                rows: last_rows,
                build_id: build_fingerprint(),
                resume,
            },
        )?;
    }

    let exit_reason: Arc<Mutex<Option<String>>> = Arc::new(Mutex::new(None));
    let shutdown_error: Arc<Mutex<Option<String>>> = Arc::new(Mutex::new(None));
    let clean_exit = Arc::new(AtomicBool::new(false));
    let (open_tx, open_rx) = mpsc::channel::<OpenNativeRequest>();

    let reader_exit = Arc::clone(&exit_reason);
    let reader_error = Arc::clone(&shutdown_error);
    let reader_clean = Arc::clone(&clean_exit);
    std::thread::spawn(move || {
        let mut stdout = io::stdout();
        loop {
            match read_raw_frame(&mut reader) {
                Ok((TAG_FRAME, bytes)) => {
                    if stdout.write_all(&bytes).is_err() || stdout.flush().is_err() {
                        break;
                    }
                }
                Ok((TAG_JSON, buf)) => {
                    let Ok(msg) = serde_json::from_slice::<ServerMsg>(&buf) else {
                        continue;
                    };
                    match msg {
                        ServerMsg::Copy { text } => {
                            if crate::util::copy_to_clipboard(&text, &mut stdout).is_err() {
                                break;
                            }
                        }
                        ServerMsg::Detached { reason } => {
                            *reader_exit.lock().unwrap() = Some(reason);
                            reader_clean.store(true, Ordering::SeqCst);
                            break;
                        }
                        ServerMsg::Shutdown { error } => {
                            *reader_error.lock().unwrap() = error;
                            reader_clean.store(true, Ordering::SeqCst);
                            break;
                        }
                        ServerMsg::OpenNative {
                            member,
                            prog,
                            args,
                            cwd,
                        } => {
                            let (done_tx, done_rx) = mpsc::channel();
                            if open_tx
                                .send(OpenNativeRequest {
                                    member,
                                    prog,
                                    args,
                                    cwd,
                                    done: done_tx,
                                })
                                .is_err()
                            {
                                break;
                            }
                            let _ = done_rx.recv();
                        }
                        ServerMsg::Pong { .. } => {}
                    }
                }
                Ok(_) => {}
                Err(_) => break,
            }
        }
        CLIENT_EXIT.store(true, Ordering::SeqCst);
    });

    while !CLIENT_EXIT.load(Ordering::SeqCst) {
        if let Ok(req) = open_rx.try_recv() {
            crate::channel::restore_terminal();
            let mut cmd = Command::new(&req.prog);
            cmd.args(&req.args);
            if !req.cwd.trim().is_empty() {
                cmd.current_dir(&req.cwd);
            }
            let status = cmd.status();
            let _ = crate::channel::enter_terminal();
            let (ok, message) = match status {
                Ok(s) if s.success() => (true, format!("Returned from @{} native TUI", req.member)),
                Ok(s) => (
                    false,
                    format!(
                        "Returned from @{} native TUI (exit {})",
                        req.member,
                        s.code().unwrap_or(-1)
                    ),
                ),
                Err(e) => (
                    false,
                    format!("launching native `{}` for @{}: {e}", req.prog, req.member),
                ),
            };
            let (cols, rows) = ratatui::crossterm::terminal::size().unwrap_or((120, 36));
            last_cols = cols;
            last_rows = rows;
            let send_ok = writer.lock().is_ok_and(|mut w| {
                write_json_frame(
                    &mut *w,
                    &ClientMsg::OpenDone {
                        message,
                        ok,
                        cols,
                        rows,
                    },
                )
                .is_ok()
            });
            let _ = req.done.send(());
            if !send_ok {
                break;
            }
            continue;
        }
        // Poll tty resize via fast TIOCGWINSZ ioctl so resize works even when
        // stdin is idle and we haven't entered crossterm's reader.
        if let Ok((cols, rows)) = ratatui::crossterm::terminal::size()
            && (cols != last_cols || rows != last_rows)
        {
            last_cols = cols;
            last_rows = rows;
            let ok = writer.lock().is_ok_and(|mut w| {
                write_json_frame(&mut *w, &ClientMsg::Resize { cols, rows }).is_ok()
            });
            if !ok {
                break;
            }
        }
        // Wait with raw libc::poll on STDIN_FILENO before touching crossterm:
        // crossterm's internal epoll loop can spin at 100% CPU on a closed/deleted
        // PTY (POLLHUP), whereas libc::poll detects POLLHUP/POLLERR immediately
        // and wakes cleanly on SIGHUP/SIGTERM.
        let mut pfd = libc::pollfd {
            fd: libc::STDIN_FILENO,
            events: libc::POLLIN,
            revents: 0,
        };
        let rc = unsafe { libc::poll(&mut pfd, 1, 40) };
        if rc < 0 {
            if io::Error::last_os_error().kind() == io::ErrorKind::Interrupted {
                continue;
            }
            break;
        }
        if (pfd.revents & (libc::POLLHUP | libc::POLLERR | libc::POLLNVAL)) != 0 {
            CLIENT_SIGNALED.store(true, Ordering::SeqCst);
            break;
        }
        if rc > 0 && (pfd.revents & libc::POLLIN) != 0 {
            let mut drained = 0usize;
            while drained < 64 && !CLIENT_EXIT.load(Ordering::SeqCst) {
                match event::poll(Duration::ZERO) {
                    Ok(true) => {
                        let Ok(ev) = event::read() else {
                            CLIENT_EXIT.store(true, Ordering::SeqCst);
                            break;
                        };
                        if let TermEvent::Resize(c, r) = ev {
                            last_cols = c;
                            last_rows = r;
                        }
                        if let Some(msg) = ClientMsg::from_term_event(ev) {
                            let ok = writer
                                .lock()
                                .is_ok_and(|mut w| write_json_frame(&mut *w, &msg).is_ok());
                            if !ok {
                                CLIENT_EXIT.store(true, Ordering::SeqCst);
                                break;
                            }
                        }
                        drained += 1;
                    }
                    Ok(false) => break,
                    Err(_) => {
                        CLIENT_EXIT.store(true, Ordering::SeqCst);
                        break;
                    }
                }
            }
        }
    }

    if let Ok(w) = writer.lock() {
        let _ = w.shutdown(Shutdown::Both);
    }
    drop(_restore);
    if let Some(reason) = exit_reason.lock().unwrap().take() {
        eprintln!("[tangent] {reason}");
        return Ok(0);
    }
    if let Some(error) = shutdown_error.lock().unwrap().take() {
        eprintln!("tangent: {error}");
        return Ok(1);
    }
    if clean_exit.load(Ordering::SeqCst) || CLIENT_SIGNALED.load(Ordering::SeqCst) {
        return Ok(0);
    }
    let log_hint = socket_dir()
        .map(|d| d.join("daemon.log").display().to_string())
        .unwrap_or_else(|_| "daemon.log".into());
    eprintln!("[tangent] Lost connection to background server unexpectedly (check {log_hint})");
    Ok(1)
}

#[cfg(test)]
mod tests {
    use super::*;
    use ratatui::Terminal;
    use ratatui::widgets::Paragraph;

    #[test]
    fn wire_events_round_trip_losslessly() {
        let cases = vec![
            TermEvent::Key(KeyEvent::new(KeyCode::Char('a'), KeyModifiers::CONTROL)),
            TermEvent::Key(KeyEvent::new(KeyCode::BackTab, KeyModifiers::SHIFT)),
            TermEvent::Key(KeyEvent::new(KeyCode::F(5), KeyModifiers::ALT)),
            TermEvent::Mouse(MouseEvent {
                kind: MouseEventKind::Down(MouseButton::Left),
                column: 12,
                row: 4,
                modifiers: KeyModifiers::NONE,
            }),
            TermEvent::Mouse(MouseEvent {
                kind: MouseEventKind::ScrollUp,
                column: 3,
                row: 9,
                modifiers: KeyModifiers::SHIFT,
            }),
            TermEvent::Paste("hello\nworld".into()),
            TermEvent::Resize(140, 42),
        ];
        for ev in cases {
            let wire = ClientMsg::from_term_event(ev.clone()).expect("convertible");
            let json = serde_json::to_vec(&wire).unwrap();
            let decoded: ClientMsg = serde_json::from_slice(&json).unwrap();
            assert_eq!(decoded.to_term_event(), Some(ev));
        }
    }

    #[test]
    fn remote_backend_renders_ansi_without_touching_tty() {
        let mut term = Terminal::new(RemoteBackend::new(40, 5)).unwrap();
        term.draw(|f| {
            f.render_widget(Paragraph::new("hello daemon"), f.area());
        })
        .unwrap();
        let bytes = term.backend_mut().take_bytes();
        let text = String::from_utf8_lossy(&bytes);
        assert!(
            text.contains("hello") && text.contains("daemon"),
            "{text:?}"
        );
        assert!(term.backend_mut().take_bytes().is_empty());

        term.backend_mut().set_size(80, 24);
        assert_eq!(term.backend().size().unwrap(), Size::new(80, 24));
    }

    #[test]
    fn framed_transport_round_trips_ansi_and_json() {
        let mut buf = Vec::new();
        write_ansi_frame(&mut buf, b"\x1b[2Jhello").unwrap();
        write_json_frame(
            &mut buf,
            &ServerMsg::Detached {
                reason: "done".into(),
            },
        )
        .unwrap();
        let mut cursor = io::Cursor::new(buf);
        let (t1, p1) = read_raw_frame(&mut cursor).unwrap();
        assert_eq!(t1, TAG_FRAME);
        assert_eq!(p1, b"\x1b[2Jhello");

        let (t2, p2) = read_raw_frame(&mut cursor).unwrap();
        assert_eq!(t2, TAG_JSON);
        let msg: ServerMsg = serde_json::from_slice(&p2).unwrap();
        assert_eq!(
            msg,
            ServerMsg::Detached {
                reason: "done".into()
            }
        );
    }

    #[test]
    fn client_writer_disconnects_stalled_peer_without_blocking() {
        let (s_writer, _s_frozen_reader) = UnixStream::pair().unwrap();
        let writer = ClientWriter::spawn(s_writer).unwrap();
        // Flood large ANSI frames while the peer never reads; the bounded
        // channel + socket timeout must reject and disconnect quickly instead
        // of hanging the caller.
        let big = vec![b'X'; 256 * 1024];
        let started = Instant::now();
        let mut failed = false;
        for _ in 0..64 {
            if !writer.send_ansi(big.clone()) {
                failed = true;
                break;
            }
        }
        assert!(failed, "stalled client must be dropped when queue fills");
        assert!(
            started.elapsed() < Duration::from_secs(2),
            "send_ansi must never block the daemon loop ({:?})",
            started.elapsed()
        );
    }
}
