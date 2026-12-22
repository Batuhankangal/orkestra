//! Real terminals for Orkestra (Windows ConPTY through `portable-pty`).
//!
//! Each terminal owns:
//! * one reader thread (blocking reads from the pseudo console output) that
//!   appends to a byte ring buffer, feeds a `vt100` parser and broadcasts the
//!   chunk to live subscribers;
//! * one waiter thread that waits for the child, records the exit code,
//!   closes the pseudo console (so the reader sees EOF) and emits
//!   [`PtyEvent::Exited`].
//!
//! No tokio runtime is needed: only `tokio::sync::broadcast` is used.

mod job;
pub mod procs;
mod resolve;

use std::collections::{BTreeMap, VecDeque};
use std::io::{Read, Write};
use std::num::NonZeroU16;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread::JoinHandle;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use bytes::Bytes;
use portable_pty::{ChildKiller, CommandBuilder, MasterPty, PtySize, native_pty_system};
use tokio::sync::broadcast;

pub use resolve::{add_path_dirs, resolve_program};
/// Job object with kill-on-close (adım 5b: the local model engine and the downloader run in one).
pub use job::Job;

pub type TerminalId = u32;

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize, PartialEq)]
#[serde(rename_all = "kebab-case")]
pub enum ShellKind {
    Powershell,
    Pwsh,
    Cmd,
    GitBash,
}

#[derive(Clone, Debug, Default)]
pub struct OpenOptions {
    /// Used when `program` is `None`; default `Powershell`.
    pub shell: Option<ShellKind>,
    /// Custom program (name resolved via PATH, PATHEXT; .cmd/.bat wrapped in `cmd.exe /c`).
    pub program: Option<String>,
    pub args: Vec<String>,
    /// Default: user home.
    pub cwd: Option<PathBuf>,
    /// Extra environment variables (e.g. ORKESTRA_TERMINAL_ID).
    pub env: Vec<(String, String)>,
    pub title: Option<String>,
    /// 0 => 120x30.
    pub cols: u16,
    pub rows: u16,
    /// Quiet mode: the whole process tree runs on one processor at idle priority.
    pub quiet: bool,
    /// Screen texts to watch for (e.g. an agent's limit message). The reader thread checks
    /// the screen after each chunk and sends [`PtyEvent::Marker`] once, for the first text
    /// that appears; no thread or timer is added.
    pub watch: Vec<String>,
}

#[derive(Clone, Debug, serde::Serialize)]
pub struct TerminalInfo {
    pub id: TerminalId,
    pub title: String,
    pub program: String,
    pub args: Vec<String>,
    pub cwd: String,
    pub pid: Option<u32>,
    pub cols: u16,
    pub rows: u16,
    pub running: bool,
    pub exit_code: Option<i64>,
    pub created_at_ms: u64,
    /// How quiet mode was applied ("job" or "process"), or why it failed ("failed: …");
    /// None when quiet mode was not asked for.
    pub quiet: Option<String>,
}

/// Resource use of a terminal's process tree at one moment.
#[derive(Clone, Copy, Debug, Default, serde::Serialize)]
pub struct TreeUsage {
    pub processes: u32,
    /// Sum of the working sets of the live processes, in bytes.
    pub memory_bytes: u64,
    /// Processor time of every process that ran in the tree, in milliseconds.
    pub cpu_time_ms: u64,
}

#[derive(Clone, Debug, serde::Serialize)]
pub struct ScreenText {
    pub text: String,
    pub cols: u16,
    pub rows: u16,
    /// 0-based row of the cursor within the visible screen (scrollback lines
    /// prepended to `text` are not counted).
    pub cursor_row: u16,
    pub cursor_col: u16,
}

/// Result of closing a terminal: how many processes its process tree had and how many are
/// still alive afterwards (0 means the close is verified).
#[derive(Clone, Copy, Debug, Default, serde::Serialize, PartialEq, Eq)]
pub struct CloseReport {
    pub processes: u32,
    pub processes_left: u32,
}

#[derive(Clone, Debug)]
pub enum PtyEvent {
    Exited {
        id: TerminalId,
        exit_code: Option<i64>,
    },
    /// A watched screen text (`OpenOptions::watch`) appeared; sent once per terminal.
    Marker {
        id: TerminalId,
        marker: String,
    },
    /// INT-006 (MIMARI §14.4): a signal the program sent through the terminal (title, bell,
    /// notification, agent status).
    Signal {
        id: TerminalId,
        signal: Signal,
    },
}

/// What a program says to its terminal besides screen text (INT-006, MIMARI §14.4).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Signal {
    /// OSC 0 or OSC 2: the window title.
    Title(String),
    /// A bell (BEL outside an escape sequence).
    Bell,
    /// OSC 9 (`9;<body>`) or OSC 777 (`777;notify;<title>;<body>`).
    Notify { kind: &'static str, title: Option<String>, body: String },
    /// OSC 7501 agent status: `7501;key=value:key=value...` (state, kind, id, progress, app,
    /// title, msg; title and msg are base64). `state` is idle, working, blocked, done, error or
    /// clear.
    Status { fields: Vec<(String, String)> },
}

/// Longest OSC 7501 payload taken (the format's own limit).
const OSC7501_MAX: usize = 4096;
/// Answer to the OSC 7501 query (`ESC ] 7501 ; ? ST`): the terminal understands it.
pub const OSC7501_ANSWER: &[u8] = b"\x1b]7501;?\x1b\\";

/// Collects the signals of one parsed chunk (vt100 callbacks).
#[derive(Default)]
struct Signals {
    found: Vec<Signal>,
    /// OSC 7501 queries seen; the reader answers each.
    queries: usize,
}

fn text_of(b: &[u8]) -> String {
    String::from_utf8_lossy(b).chars().filter(|c| !c.is_control()).take(500).collect()
}

impl vt100::Callbacks for Signals {
    fn audible_bell(&mut self, _: &mut vt100::Screen) {
        self.found.push(Signal::Bell);
    }
    fn set_window_title(&mut self, _: &mut vt100::Screen, title: &[u8]) {
        self.found.push(Signal::Title(text_of(title)));
    }
    fn unhandled_osc(&mut self, _: &mut vt100::Screen, params: &[&[u8]]) {
        match params {
            // A title with ';' in it arrives split.
            [b"0" | b"2", rest @ ..] if !rest.is_empty() => self.found.push(Signal::Title(text_of(&rest.join(&b';')))),
            // OSC 9;4 is a progress bar (ConEmu, Windows Terminal), not a notification.
            [b"9", b"4", ..] => {}
            [b"9", rest @ ..] if !rest.is_empty() => {
                self.found.push(Signal::Notify { kind: "osc9", title: None, body: text_of(&rest.join(&b';')) })
            }
            [b"777", b"notify", title, rest @ ..] => self.found.push(Signal::Notify {
                kind: "osc777",
                title: Some(text_of(title)).filter(|t| !t.is_empty()),
                body: text_of(&rest.join(&b';')),
            }),
            [b"7501", b"?"] => self.queries += 1,
            [b"7501", rest @ ..] if !rest.is_empty() => {
                let raw = rest.join(&b';');
                if raw.len() > OSC7501_MAX {
                    return;
                }
                let fields: Vec<(String, String)> = String::from_utf8_lossy(&raw)
                    .split(':')
                    .filter_map(|kv| kv.split_once('='))
                    .map(|(k, v)| (k.trim().to_string(), v.trim().to_string()))
                    .filter(|(k, _)| !k.is_empty())
                    .collect();
                if !fields.is_empty() {
                    self.found.push(Signal::Status { fields });
                }
            }
            _ => {}
        }
    }
}

#[derive(Debug, thiserror::Error)]
pub enum PtyError {
    #[error("not_found")]
    NotFound(TerminalId),
    #[error("program_not_found: {0}")]
    ProgramNotFound(String),
    #[error("io: {0}")]
    Io(String),
}

const DEFAULT_COLS: u16 = 120;
const DEFAULT_ROWS: u16 = 30;
const SCROLLBACK_LINES: usize = 1000;
const READ_CHUNK: usize = 16 * 1024;
const STREAM_CAPACITY: usize = 256;
const EVENT_CAPACITY: usize = 256;
const JOIN_TIMEOUT: Duration = Duration::from_secs(5);
const DSR_REQUEST: &[u8] = b"\x1b[6n";

static LIVE_THREADS: AtomicUsize = AtomicUsize::new(0);

/// Number of reader/waiter threads of this crate that are still running
/// (process wide). Used by tests to prove that `close` leaks no thread.
#[doc(hidden)]
pub fn live_threads() -> usize {
    LIVE_THREADS.load(Ordering::SeqCst)
}

struct ThreadCountGuard;

impl Drop for ThreadCountGuard {
    fn drop(&mut self) {
        LIVE_THREADS.fetch_sub(1, Ordering::SeqCst);
    }
}

fn spawn_tracked<F>(name: String, f: F) -> Result<JoinHandle<()>, PtyError>
where
    F: FnOnce() + Send + 'static,
{
    LIVE_THREADS.fetch_add(1, Ordering::SeqCst);
    std::thread::Builder::new()
        .name(name)
        .spawn(move || {
            let _guard = ThreadCountGuard;
            f();
        })
        .map_err(|e| {
            LIVE_THREADS.fetch_sub(1, Ordering::SeqCst);
            PtyError::Io(format!("thread_spawn: {e}"))
        })
}

/// Locks a mutex, recovering the data if another thread panicked with it.
fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|p| p.into_inner())
}

fn join_with_timeout(handle: JoinHandle<()>, timeout: Duration) -> bool {
    let start = Instant::now();
    loop {
        if handle.is_finished() {
            let _ = handle.join();
            return true;
        }
        if start.elapsed() >= timeout {
            // Detach: the thread keeps its own counter guard.
            return false;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
}

fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

fn io_err(e: impl std::fmt::Display) -> PtyError {
    PtyError::Io(e.to_string())
}

/// Output side of a terminal: ring buffer, screen model and live stream.
/// The reader appends and broadcasts under this one lock; `subscribe` takes
/// the snapshot and the receiver under the same lock, so no byte is lost or
/// duplicated between replay and live stream.
struct Output {
    ring: VecDeque<u8>,
    cap: usize,
    parser: vt100::Parser<Signals>,
    tx: broadcast::Sender<Bytes>,
    /// Bytes held back from the previous read because they may be the start
    /// of a cursor position request split across reads.
    pending: Vec<u8>,
    /// Watched screen texts; emptied once one of them was seen.
    watch: Vec<String>,
}

impl Output {
    fn new(cap: usize, rows: u16, cols: u16, watch: Vec<String>) -> Self {
        let (tx, _rx) = broadcast::channel(STREAM_CAPACITY);
        Output {
            watch,
            ring: VecDeque::with_capacity(cap.min(1 << 20)),
            cap,
            parser: vt100::Parser::new_with_callbacks(nz(rows), nz(cols), SCROLLBACK_LINES, Signals::default()),
            tx,
            pending: Vec::new(),
        }
    }

    /// The first watched text now on the screen, if any; after a hit nothing is watched.
    fn watched_hit(&mut self) -> Option<String> {
        if self.watch.is_empty() {
            return None;
        }
        let text = self.parser.screen().contents();
        let hit = self.watch.iter().find(|m| !m.is_empty() && text.contains(m.as_str())).cloned()?;
        self.watch.clear();
        Some(hit)
    }

    fn push_ring(&mut self, chunk: &[u8]) {
        if self.cap == 0 {
            return;
        }
        if chunk.len() >= self.cap {
            self.ring.clear();
            self.ring.extend(&chunk[chunk.len() - self.cap..]);
            return;
        }
        let overflow = (self.ring.len() + chunk.len()).saturating_sub(self.cap);
        if overflow > 0 {
            self.ring.drain(..overflow);
        }
        self.ring.extend(chunk);
    }

    fn snapshot(&self) -> Bytes {
        let (a, b) = self.ring.as_slices();
        let mut v = Vec::with_capacity(a.len() + b.len());
        v.extend_from_slice(a);
        v.extend_from_slice(b);
        Bytes::from(v)
    }

    /// Removes cursor position requests (`ESC[6n`) from the stream and
    /// returns the remaining bytes plus the number of requests removed. A
    /// trailing partial request is held back until the next read.
    fn filter_dsr(&mut self, input: &[u8]) -> (Vec<u8>, usize) {
        let mut data = std::mem::take(&mut self.pending);
        data.extend_from_slice(input);
        let mut out = Vec::with_capacity(data.len());
        let mut count = 0;
        let mut i = 0;
        while i < data.len() {
            if data[i] == 0x1b {
                let rest = &data[i..];
                if rest.starts_with(DSR_REQUEST) {
                    count += 1;
                    i += DSR_REQUEST.len();
                    continue;
                }
                if rest.len() < DSR_REQUEST.len() && DSR_REQUEST.starts_with(rest) {
                    self.pending = rest.to_vec();
                    break;
                }
            }
            out.push(data[i]);
            i += 1;
        }
        (out, count)
    }
}

fn nz(v: u16) -> NonZeroU16 {
    NonZeroU16::new(v).unwrap_or(NonZeroU16::MIN)
}

struct Meta {
    title: String,
    cols: u16,
    rows: u16,
    running: bool,
    exit_code: Option<i64>,
}

type SharedWriter = Arc<Mutex<Option<Box<dyn Write + Send>>>>;

struct Terminal {
    id: TerminalId,
    program: String,
    args: Vec<String>,
    cwd: String,
    pid: Option<u32>,
    created_at_ms: u64,
    meta: Mutex<Meta>,
    output: Arc<Mutex<Output>>,
    writer: SharedWriter,
    master: Mutex<Option<Box<dyn MasterPty + Send>>>,
    killer: Mutex<Box<dyn ChildKiller + Send + Sync>>,
    /// The terminal's process tree (None when Windows refused a job object).
    job: Option<job::Job>,
    quiet: Option<String>,
    reader: Mutex<Option<JoinHandle<()>>>,
    waiter: Mutex<Option<JoinHandle<()>>>,
    closed: AtomicBool,
}

impl Terminal {
    fn info(&self) -> TerminalInfo {
        let m = lock(&self.meta);
        TerminalInfo {
            id: self.id,
            title: m.title.clone(),
            program: self.program.clone(),
            args: self.args.clone(),
            cwd: self.cwd.clone(),
            pid: self.pid,
            cols: m.cols,
            rows: m.rows,
            running: m.running,
            exit_code: m.exit_code,
            created_at_ms: self.created_at_ms,
            quiet: self.quiet.clone(),
        }
    }

    /// Closes the pseudo console and the input pipe. The master is taken out
    /// under its lock and dropped after the lock is released, because
    /// `ClosePseudoConsole` may block until the reader drains the output.
    fn release_console(&self) {
        let writer = lock(&self.writer).take();
        drop(writer);
        let master = lock(&self.master).take();
        drop(master);
    }

    fn join_reader(&self) {
        let handle = lock(&self.reader).take();
        if let Some(h) = handle {
            join_with_timeout(h, JOIN_TIMEOUT);
        }
    }
}

struct Registry {
    terminals: BTreeMap<TerminalId, Arc<Terminal>>,
    next_id: TerminalId,
}

pub struct TerminalManager {
    registry: Mutex<Registry>,
    buffer_bytes: AtomicUsize,
    events_tx: broadcast::Sender<PtyEvent>,
}

impl TerminalManager {
    /// `buffer_bytes`: ring buffer size per terminal.
    pub fn new(buffer_bytes: usize) -> Arc<Self> {
        let (events_tx, _rx) = broadcast::channel(EVENT_CAPACITY);
        Arc::new(TerminalManager {
            registry: Mutex::new(Registry {
                terminals: BTreeMap::new(),
                next_id: 1,
            }),
            buffer_bytes: AtomicUsize::new(buffer_bytes),
            events_tx,
        })
    }

    /// Applies to terminals opened after this call.
    pub fn set_buffer_bytes(&self, n: usize) {
        self.buffer_bytes.store(n, Ordering::SeqCst);
    }

    pub fn open(&self, opts: OpenOptions) -> Result<TerminalInfo, PtyError> {
        let id = {
            let mut reg = lock(&self.registry);
            let mut id = reg.next_id.max(1);
            while reg.terminals.contains_key(&id) {
                id = id.wrapping_add(1).max(1);
            }
            reg.next_id = id.wrapping_add(1).max(1);
            id
        };
        self.spawn_terminal(id, opts)
    }

    /// Opens a terminal with a fixed id (restore after restart). Later `open`
    /// calls continue above the highest id. Fails with `Io("id_in_use")` when
    /// the id is taken.
    pub fn open_with_id(
        &self,
        id: TerminalId,
        opts: OpenOptions,
    ) -> Result<TerminalInfo, PtyError> {
        {
            let mut reg = lock(&self.registry);
            if reg.terminals.contains_key(&id) {
                return Err(PtyError::Io("id_in_use".into()));
            }
            if id >= reg.next_id {
                reg.next_id = id.wrapping_add(1).max(1);
            }
        }
        self.spawn_terminal(id, opts)
    }

    fn spawn_terminal(&self, id: TerminalId, opts: OpenOptions) -> Result<TerminalInfo, PtyError> {
        let (program, args) = resolve_program(&opts)?;
        let cwd = match &opts.cwd {
            Some(c) => {
                if !c.is_dir() {
                    return Err(PtyError::Io(format!("cwd_not_found: {}", c.display())));
                }
                c.clone()
            }
            None => home_dir(),
        };
        let cols = if opts.cols == 0 {
            DEFAULT_COLS
        } else {
            opts.cols
        };
        let rows = if opts.rows == 0 {
            DEFAULT_ROWS
        } else {
            opts.rows
        };
        let title = opts
            .title
            .clone()
            .unwrap_or_else(|| default_title(&program));

        let pair = native_pty_system()
            .openpty(PtySize {
                rows,
                cols,
                pixel_width: 0,
                pixel_height: 0,
            })
            .map_err(|e| PtyError::Io(format!("openpty: {e:#}")))?;
        let reader = pair
            .master
            .try_clone_reader()
            .map_err(|e| PtyError::Io(format!("reader: {e:#}")))?;
        let writer = pair
            .master
            .take_writer()
            .map_err(|e| PtyError::Io(format!("writer: {e:#}")))?;

        let mut cmd = CommandBuilder::new(&program);
        cmd.args(&args);
        cmd.cwd(&cwd);
        cmd.env("TERM", "xterm-256color");
        cmd.env("COLORTERM", "truecolor");
        // INT-006 (MIMARI §14.4): programs that look at TERM_PROGRAM see Orkestra.
        cmd.env("TERM_PROGRAM", "Orkestra");
        cmd.env("TERM_PROGRAM_VERSION", env!("CARGO_PKG_VERSION"));
        for (k, v) in &opts.env {
            cmd.env(k, v);
        }

        let spawned = pair.slave.spawn_command(cmd);
        // The slave shares the pseudo console with the master; drop it now so
        // that dropping the master later really calls ClosePseudoConsole.
        drop(pair.slave);
        let mut child = spawned.map_err(|e| PtyError::Io(format!("spawn: {e:#}")))?;
        let killer = child.clone_killer();
        let pid = child.process_id();
        let job = pid.and_then(job::Job::for_process);
        let quiet = if opts.quiet {
            Some(match (&job, pid) {
                (Some(j), Some(p)) => j.apply_quiet(p).map(str::to_string).unwrap_or_else(|e| format!("failed: {e}")),
                _ => "failed: the terminal has no process tree".to_string(),
            })
        } else {
            None
        };

        let buffer_bytes = self.buffer_bytes.load(Ordering::SeqCst);
        let term = Arc::new(Terminal {
            id,
            program,
            args,
            cwd: cwd.to_string_lossy().to_string(),
            pid,
            created_at_ms: now_ms(),
            meta: Mutex::new(Meta {
                title,
                cols,
                rows,
                running: true,
                exit_code: None,
            }),
            output: Arc::new(Mutex::new(Output::new(buffer_bytes, rows, cols, opts.watch.clone()))),
            writer: Arc::new(Mutex::new(Some(writer))),
            master: Mutex::new(Some(pair.master)),
            killer: Mutex::new(killer),
            job,
            quiet,
            reader: Mutex::new(None),
            waiter: Mutex::new(None),
            closed: AtomicBool::new(false),
        });

        // Insert before the waiter starts: a short-lived program may exit
        // before `open` returns and the waiter must find its entry.
        {
            let mut reg = lock(&self.registry);
            if reg.terminals.contains_key(&id) {
                drop(reg);
                let _ = lock(&term.killer).kill();
                term.release_console();
                return Err(PtyError::Io("id_in_use".into()));
            }
            reg.terminals.insert(id, term.clone());
        }

        // Reader thread: pseudo console output -> ring + parser + broadcast.
        let reader_handle = {
            let output = term.output.clone();
            let writer = term.writer.clone();
            let events = self.events_tx.clone();
            spawn_tracked(format!("orkestra-pty-read-{id}"), move || {
                read_loop(reader, &output, &writer, id, &events)
            })
        };
        let reader_handle = match reader_handle {
            Ok(h) => h,
            Err(e) => {
                lock(&self.registry).terminals.remove(&id);
                let _ = child.kill();
                term.release_console();
                return Err(e);
            }
        };
        *lock(&term.reader) = Some(reader_handle);

        // Waiter thread: owns the child.
        let waiter_handle = {
            let term = term.clone();
            let events = self.events_tx.clone();
            spawn_tracked(format!("orkestra-pty-wait-{id}"), move || {
                let status = child.wait();
                let exit_code = status.ok().map(|s| s.exit_code() as i32 as i64);
                {
                    let mut m = lock(&term.meta);
                    m.running = false;
                    m.exit_code = exit_code;
                }
                // ConPTY: the reader sees EOF only after the pseudo console
                // is closed. Close it, let the reader drain the last output,
                // then report the exit.
                term.release_console();
                term.join_reader();
                if !term.closed.load(Ordering::SeqCst) {
                    let _ = events.send(PtyEvent::Exited { id, exit_code });
                }
            })
        };
        match waiter_handle {
            Ok(h) => *lock(&term.waiter) = Some(h),
            Err(e) => {
                lock(&self.registry).terminals.remove(&id);
                term.closed.store(true, Ordering::SeqCst);
                let _ = lock(&term.killer).kill();
                term.release_console();
                term.join_reader();
                return Err(e);
            }
        }

        Ok(term.info())
    }

    pub fn list(&self) -> Vec<TerminalInfo> {
        let terms: Vec<Arc<Terminal>> = lock(&self.registry).terminals.values().cloned().collect();
        terms.iter().map(|t| t.info()).collect()
    }

    pub fn get(&self, id: TerminalId) -> Result<TerminalInfo, PtyError> {
        Ok(self.term(id)?.info())
    }

    pub fn write(&self, id: TerminalId, data: &[u8]) -> Result<(), PtyError> {
        let term = self.term(id)?;
        let mut guard = lock(&term.writer);
        match guard.as_mut() {
            Some(w) => {
                w.write_all(data).map_err(io_err)?;
                w.flush().map_err(io_err)
            }
            None => Err(PtyError::Io("not_running".into())),
        }
    }

    /// True when the program turned bracketed paste on (`ESC [ ? 2004 h`): it then understands a
    /// paste wrapped in `ESC [ 200 ~` ... `ESC [ 201 ~` (INT-006, MIMARI §14.4).
    pub fn bracketed_paste(&self, id: TerminalId) -> Result<bool, PtyError> {
        let term = self.term(id)?;
        let out = lock(&term.output);
        Ok(out.parser.screen().bracketed_paste())
    }

    pub fn resize(&self, id: TerminalId, cols: u16, rows: u16) -> Result<(), PtyError> {
        if cols == 0 || rows == 0 {
            return Err(PtyError::Io("invalid_size".into()));
        }
        let term = self.term(id)?;
        {
            let master = lock(&term.master);
            if let Some(m) = master.as_ref() {
                m.resize(PtySize {
                    rows,
                    cols,
                    pixel_width: 0,
                    pixel_height: 0,
                })
                .map_err(|e| PtyError::Io(format!("resize: {e:#}")))?;
            }
        }
        lock(&term.output).parser.set_size(nz(rows), nz(cols));
        let mut m = lock(&term.meta);
        m.cols = cols;
        m.rows = rows;
        Ok(())
    }

    /// Plain text of the screen (no escape codes), preceded by up to
    /// `scrollback_lines` lines of scrollback. Trailing spaces of each line
    /// and trailing empty lines are removed.
    pub fn read_screen(
        &self,
        id: TerminalId,
        scrollback_lines: usize,
    ) -> Result<ScreenText, PtyError> {
        let term = self.term(id)?;
        let mut out = lock(&term.output);
        let screen = out.parser.screen_mut();
        let (rows, cols) = screen.size();
        let (rows, cols) = (rows.get(), cols.get());
        let mut lines: Vec<String> = Vec::new();

        let mut remaining = scrollback_lines.min(screen.scrollback_len());
        while remaining > 0 {
            // With offset k the first k visible rows are the last k
            // scrollback lines (in windows of at most `rows`).
            screen.set_scrollback(remaining);
            let take = remaining.min(usize::from(rows));
            lines.extend(screen.rows(0, cols).take(take));
            remaining -= take;
        }
        screen.set_scrollback(0);
        lines.extend(screen.rows(0, cols));
        let (cursor_row, cursor_col) = screen.cursor_position();
        drop(out);

        let mut lines: Vec<String> = lines
            .into_iter()
            .map(|l| l.trim_end().to_string())
            .collect();
        while lines.last().is_some_and(|l| l.is_empty()) {
            lines.pop();
        }
        Ok(ScreenText {
            text: lines.join("\n"),
            cols,
            rows,
            cursor_row,
            cursor_col,
        })
    }

    pub fn rename(&self, id: TerminalId, title: &str) -> Result<(), PtyError> {
        let term = self.term(id)?;
        lock(&term.meta).title = title.to_string();
        Ok(())
    }

    /// Kills the child, frees everything and removes the terminal from the
    /// list. No `Exited` event is emitted for a closed terminal.
    pub fn close(&self, id: TerminalId) -> Result<CloseReport, PtyError> {
        let term = lock(&self.registry)
            .terminals
            .remove(&id)
            .ok_or(PtyError::NotFound(id))?;
        Ok(Self::teardown(&term))
    }

    /// Process ids of the terminal's live process tree (the program and everything it
    /// started). Empty when the tree is unknown.
    pub fn process_ids(&self, id: TerminalId) -> Result<Vec<u32>, PtyError> {
        let term = self.term(id)?;
        Ok(term.job.as_ref().map(|j| j.pids()).unwrap_or_default())
    }

    /// The terminal whose process tree holds process `pid`, if any.
    pub fn terminal_of_pid(&self, pid: u32) -> Option<TerminalId> {
        let terms: Vec<Arc<Terminal>> = lock(&self.registry).terminals.values().cloned().collect();
        terms.iter().find(|t| t.pid == Some(pid) || t.job.as_ref().is_some_and(|j| j.pids().contains(&pid))).map(|t| t.id)
    }

    /// Memory and processor time of the terminal's process tree, read now.
    pub fn usage(&self, id: TerminalId) -> Result<TreeUsage, PtyError> {
        let term = self.term(id)?;
        Ok(match &term.job {
            Some(j) => {
                let pids = j.pids();
                TreeUsage {
                    processes: pids.len() as u32,
                    memory_bytes: procs::working_set(&pids),
                    cpu_time_ms: j.cpu_time() / 10_000,
                }
            }
            None => TreeUsage::default(),
        })
    }

    /// (priority class, affinity mask) of the terminal's program, read from Windows.
    pub fn priority(&self, id: TerminalId) -> Result<Option<(u32, usize)>, PtyError> {
        let term = self.term(id)?;
        Ok(term.pid.and_then(procs::priority))
    }

    fn teardown(term: &Arc<Terminal>) -> CloseReport {
        term.closed.store(true, Ordering::SeqCst);
        // The whole process tree first, so no grandchild outlives the terminal.
        let report = match &term.job {
            Some(job) => {
                let processes = job.active();
                let processes_left = job.terminate(Duration::from_secs(3));
                CloseReport { processes, processes_left }
            }
            None => CloseReport::default(),
        };
        let _ = lock(&term.killer).kill();
        term.release_console();
        let waiter = lock(&term.waiter).take();
        if let Some(h) = waiter {
            join_with_timeout(h, JOIN_TIMEOUT);
        }
        term.join_reader();
        report
    }

    /// `(replay, live)`: the current ring buffer contents and a receiver for
    /// everything read after it, taken atomically.
    pub fn subscribe(
        &self,
        id: TerminalId,
    ) -> Result<(Bytes, broadcast::Receiver<Bytes>), PtyError> {
        let term = self.term(id)?;
        let out = lock(&term.output);
        Ok((out.snapshot(), out.tx.subscribe()))
    }

    pub fn events(&self) -> broadcast::Receiver<PtyEvent> {
        self.events_tx.subscribe()
    }

    /// Kills all children and frees all terminals.
    pub fn shutdown(&self) {
        let terms: Vec<Arc<Terminal>> = {
            let mut reg = lock(&self.registry);
            std::mem::take(&mut reg.terminals).into_values().collect()
        };
        for t in &terms {
            t.closed.store(true, Ordering::SeqCst);
            let _ = lock(&t.killer).kill();
        }
        for t in &terms {
            let _ = Self::teardown(t);
        }
    }

    fn term(&self, id: TerminalId) -> Result<Arc<Terminal>, PtyError> {
        lock(&self.registry)
            .terminals
            .get(&id)
            .cloned()
            .ok_or(PtyError::NotFound(id))
    }
}

impl Drop for TerminalManager {
    fn drop(&mut self) {
        self.shutdown();
    }
}

/// Blocking read loop of one terminal; ends on EOF or error (after the
/// pseudo console is closed).
fn read_loop(
    mut reader: Box<dyn Read + Send>,
    output: &Mutex<Output>,
    writer: &SharedWriter,
    id: TerminalId,
    events: &broadcast::Sender<PtyEvent>,
) {
    let mut buf = vec![0u8; READ_CHUNK];
    loop {
        let n = match reader.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => n,
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(_) => break,
        };
        let mut hit = None;
        let mut signals = Vec::new();
        let mut queries = 0;
        let reply = {
            let mut out = lock(output);
            // ConPTY (created with INHERIT_CURSOR) sends a cursor position
            // request and holds output until it gets an answer. The core
            // answers it and removes the request from the stream, so that it
            // works with nobody attached and an attached emulator (xterm.js)
            // does not send a second answer, which ConPTY would read as a key.
            let (data, requests) = out.filter_dsr(&buf[..n]);
            if !data.is_empty() {
                let chunk = Bytes::from(data);
                out.push_ring(&chunk);
                out.parser.process(&chunk);
                // Never blocks; lagging receivers see `Lagged`, not back-pressure.
                let _ = out.tx.send(chunk);
                hit = out.watched_hit();
                let cb = out.parser.callbacks_mut();
                signals = std::mem::take(&mut cb.found);
                queries = std::mem::take(&mut cb.queries);
            }
            if requests > 0 {
                let (row, col) = out.parser.screen().cursor_position();
                Some(format!("\x1b[{};{}R", row + 1, col + 1).repeat(requests))
            } else {
                None
            }
        };
        if let Some(marker) = hit {
            let _ = events.send(PtyEvent::Marker { id, marker });
        }
        for signal in signals {
            let _ = events.send(PtyEvent::Signal { id, signal });
        }
        let reply = match (reply, queries) {
            (r, 0) => r.map(String::into_bytes),
            (r, n) => {
                let mut b = r.map(String::into_bytes).unwrap_or_default();
                for _ in 0..n {
                    b.extend_from_slice(OSC7501_ANSWER);
                }
                Some(b)
            }
        };
        if let Some(reply) = reply {
            if let Some(w) = lock(writer).as_mut() {
                let _ = w.write_all(&reply);
                let _ = w.flush();
            }
        }
    }
}

fn home_dir() -> PathBuf {
    std::env::var_os("USERPROFILE")
        .or_else(|| std::env::var_os("HOME"))
        .map(PathBuf::from)
        .filter(|p| p.is_dir())
        .or_else(|| std::env::current_dir().ok())
        .unwrap_or_else(|| PathBuf::from("."))
}

fn default_title(program: &str) -> String {
    std::path::Path::new(program)
        .file_stem()
        .map(|s| s.to_string_lossy().to_string())
        .unwrap_or_else(|| program.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ring_keeps_only_the_newest_bytes() {
        let mut out = Output::new(8, 24, 80, vec![]);
        out.push_ring(b"abcde");
        out.push_ring(b"fghij");
        assert_eq!(&out.snapshot()[..], b"cdefghij");
        out.push_ring(b"0123456789");
        assert_eq!(&out.snapshot()[..], b"23456789");
    }

    /// A watched text split across chunks and wrapped in escape codes is found on the screen,
    /// once; text that never appears is not reported.
    #[test]
    fn watched_text_is_found_once_on_the_screen() {
        let mut out = Output::new(1024, 24, 80, vec!["usage limit reached".into()]);
        out.parser.process(b"working \x1b[1musage li");
        assert_eq!(out.watched_hit(), None, "half of the text is not a hit");
        out.parser.process(b"mit\x1b[0m reached");
        assert_eq!(out.watched_hit().as_deref(), Some("usage limit reached"), "split and styled: the screen text matches");
        out.parser.process(b"\r\nusage limit reached again");
        assert_eq!(out.watched_hit(), None, "reported once");
        let mut quiet = Output::new(1024, 24, 80, vec!["NOPE".into()]);
        quiet.parser.process(b"usage limit reached");
        assert_eq!(quiet.watched_hit(), None);
    }

    #[test]
    fn dsr_request_is_removed_and_counted() {
        let mut out = Output::new(64, 24, 80, vec![]);
        let (data, n) = out.filter_dsr(b"ab\x1b[6ncd");
        assert_eq!((data.as_slice(), n), (&b"abcd"[..], 1));
        // Split across two reads.
        let (data, n) = out.filter_dsr(b"xy\x1b[");
        assert_eq!((data.as_slice(), n), (&b"xy"[..], 0));
        let (data, n) = out.filter_dsr(b"6nz");
        assert_eq!((data.as_slice(), n), (&b"z"[..], 1));
        // Other escape sequences pass through untouched.
        let (data, n) = out.filter_dsr(b"\x1b[5n\x1b[?25h");
        assert_eq!((data.as_slice(), n), (&b"\x1b[5n\x1b[?25h"[..], 0));
        // A held-back prefix that turns out not to be a request is kept.
        let (data, _) = out.filter_dsr(b"\x1b");
        assert!(data.is_empty());
        let (data, n) = out.filter_dsr(b"[0m");
        assert_eq!((data.as_slice(), n), (&b"\x1b[0m"[..], 0));
    }
}
