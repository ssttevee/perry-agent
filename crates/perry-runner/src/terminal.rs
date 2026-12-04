//! Terminals: shells on a PTY with a replay buffer (design-v2 section 8.3).
//!
//! - [`Terminals`] owns all terminals of the runner. A terminal belongs to a session.
//! - Each output byte has an offset (0 at the start of the terminal). The terminal keeps the
//!   last [`REPLAY_BYTES`] bytes.
//! - Output goes to watchers as [`TerminalEvent`]s on a `broadcast` channel. The reader thread
//!   appends the bytes and sends the event under the same lock that [`Terminals::subscribe`]
//!   uses to take the replay and the receiver. So a byte is in the replay or in the stream of
//!   the receiver, never in both and never in none.
//! - A terminal stays open when nobody watches. It ends after [`IDLE_TIMEOUT`] without a
//!   watcher, when the shell exits, on [`Terminals::close`] and on
//!   [`Terminals::close_session`].
//! - Terminals do not live through a runner restart.

use std::collections::{HashMap, VecDeque};
use std::io::{Read, Write};
use std::path::Path;
use std::sync::mpsc as std_mpsc;
use std::sync::{Arc, Mutex, MutexGuard, Weak};
use std::time::Duration;

use nix::sys::signal::{Signal, killpg};
use nix::unistd::Pid;
use perry_protocol::terminal::{
    MAX_INPUT_BYTES, SizeLog, TerminalResizeAt, TerminalSize, size_is_valid,
};
use perry_protocol::{SessionId, TerminalExitReason, TerminalId, UserId};
use portable_pty::{CommandBuilder, PtySize, native_pty_system};
use tokio::runtime::Handle;
use tokio::sync::broadcast;

/// The number of output bytes that a terminal keeps for a replay.
pub const REPLAY_BYTES: usize = 512 * 1024;

/// A terminal without a watcher ends after this time.
pub const IDLE_TIMEOUT: Duration = Duration::from_secs(24 * 3600);

/// The most output chunks that a slow watcher can lag behind before it loses output.
const STREAM_CAPACITY: usize = 4096;

/// The most queued input messages for one terminal.
const INPUT_QUEUE: usize = 1024;

/// How long the runner waits after `SIGHUP` before it sends `SIGKILL`.
const KILL_GRACE: Duration = Duration::from_secs(2);

/// How long the exit of a shell waits for the end of the output.
const DRAIN_GRACE: Duration = Duration::from_secs(1);

/// An error of a terminal call. `code` is the code of the runner `error` message.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{message}")]
pub struct TerminalError {
    pub code: &'static str,
    pub message: String,
}

impl TerminalError {
    fn new(code: &'static str, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
        }
    }

    fn unknown(id: TerminalId) -> Self {
        Self::new("unknown_terminal", format!("unknown terminal {id}"))
    }
}

/// The program that a terminal runs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Shell {
    pub program: String,
    pub args: Vec<String>,
}

impl Shell {
    /// `$SHELL -l`, or `/bin/bash -l` when `SHELL` is not set.
    pub fn from_env() -> Self {
        let program = std::env::var("SHELL")
            .ok()
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "/bin/bash".to_owned());
        Self {
            program,
            args: vec!["-l".to_owned()],
        }
    }
}

/// Settings of [`Terminals`].
#[derive(Debug, Clone)]
pub struct TerminalConfig {
    pub shell: Shell,
    /// Bytes kept for a replay.
    pub replay_bytes: usize,
    /// Time without a watcher before a terminal ends.
    pub idle_timeout: Duration,
}

impl Default for TerminalConfig {
    fn default() -> Self {
        Self {
            shell: Shell::from_env(),
            replay_bytes: REPLAY_BYTES,
            idle_timeout: IDLE_TIMEOUT,
        }
    }
}

/// Something that happens in a terminal. Delivered in order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TerminalEvent {
    /// Output. `offset` is the byte offset of the first byte of `data`.
    Output { offset: u64, data: Arc<[u8]> },
    /// The PTY size changed. The new size applies before the output byte at `offset`.
    Resize { offset: u64, cols: u16, rows: u16 },
    /// The terminal ended. It is the last event.
    Exited {
        code: Option<i32>,
        reason: TerminalExitReason,
    },
}

/// What the server gave at `terminal_open`. The runner keeps it for `terminal_list`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TerminalMeta {
    pub title: String,
    pub created_by: Option<UserId>,
    /// An RFC 3339 time. Empty when the server gave none.
    pub created_at: String,
    /// The environment settings for the shell (design-v9 section 11.4). They go first: the
    /// variables that the runner sets for the terminal win.
    pub env: std::collections::BTreeMap<String, String>,
}

/// The kept output of a terminal.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Replay {
    /// The offset of the first byte of `data`.
    pub offset: u64,
    pub data: Vec<u8>,
    /// The PTY size at `offset`.
    pub start_size: TerminalSize,
    /// The resizes after `offset`, in order. The new size applies before the byte at the
    /// offset of the entry. An entry at the end of `data` is possible.
    pub resizes: Vec<TerminalResizeAt>,
}

struct Core {
    /// The last bytes of the output.
    ring: VecDeque<u8>,
    /// The offset after the last byte of the output.
    end: u64,
    /// The PTY sizes: the size at the start of the ring and the resizes after it.
    sizes: SizeLog,
    watchers: usize,
    /// Grows each time a timer starts or a watcher arrives. A timer only acts when its
    /// number is still the current one.
    idle_gen: u64,
    /// Why the runner ended the terminal on purpose. `None` means "the shell ended".
    close_reason: Option<TerminalExitReason>,
    /// The `Exited` event was sent.
    finished: bool,
}

struct Terminal {
    id: TerminalId,
    session_id: SessionId,
    meta: TerminalMeta,
    core: Mutex<Core>,
    events: broadcast::Sender<TerminalEvent>,
    master: Mutex<Box<dyn portable_pty::MasterPty + Send>>,
    input: std_mpsc::SyncSender<Vec<u8>>,
    /// The process ID of the shell (a session leader and process group leader).
    pid: Option<u32>,
    replay_bytes: usize,
    idle_timeout: Duration,
    handle: Handle,
    owner: Weak<Terminals>,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// The terminals of a runner.
pub struct Terminals {
    config: TerminalConfig,
    handle: Handle,
    map: Mutex<HashMap<TerminalId, Arc<Terminal>>>,
}

/// A watcher of one terminal. It holds the live events. Drop it to stop the watch.
///
/// A terminal with no [`Subscription`] starts its idle timer.
pub struct Subscription {
    pub events: broadcast::Receiver<TerminalEvent>,
    terminal: Arc<Terminal>,
}

impl Drop for Subscription {
    fn drop(&mut self) {
        let t = &self.terminal;
        let mut core = lock(&t.core);
        core.watchers = core.watchers.saturating_sub(1);
        if core.watchers == 0 {
            t.start_idle_timer(&mut core);
        }
    }
}

impl Terminals {
    /// Make the manager. Call it inside a Tokio runtime: the idle timers run there.
    pub fn new(config: TerminalConfig) -> Arc<Self> {
        Arc::new(Self {
            config,
            handle: Handle::current(),
            map: Mutex::new(HashMap::new()),
        })
    }

    fn get(&self, id: TerminalId) -> Result<Arc<Terminal>, TerminalError> {
        lock(&self.map)
            .get(&id)
            .cloned()
            .ok_or_else(|| TerminalError::unknown(id))
    }

    /// The IDs of the open terminals.
    pub fn ids(&self) -> Vec<TerminalId> {
        lock(&self.map).keys().copied().collect()
    }

    /// Start a shell in `cwd` on a new PTY.
    pub fn open(
        self: &Arc<Self>,
        id: TerminalId,
        session_id: SessionId,
        cwd: &Path,
        cols: u16,
        rows: u16,
    ) -> Result<(), TerminalError> {
        self.open_with(id, session_id, cwd, cols, rows, TerminalMeta::default())
    }

    /// The open terminals, with the data that the server gave at open. Sorted by creation
    /// time and then by ID. The runner forgets an ended terminal, so none has `exited`.
    pub fn list(&self) -> Vec<perry_protocol::Terminal> {
        let all: Vec<_> = lock(&self.map).values().cloned().collect();
        let mut out: Vec<_> = all
            .iter()
            .filter(|t| !lock(&t.core).finished)
            .map(|t| perry_protocol::Terminal {
                id: t.id,
                session_id: t.session_id,
                title: t.meta.title.clone(),
                created_by: t.meta.created_by,
                created_at: t.meta.created_at.clone(),
                exited: false,
                executor_id: None,
                executor_name: None,
            })
            .collect();
        out.sort_by(|a, b| {
            (&a.created_at, a.id.to_string()).cmp(&(&b.created_at, b.id.to_string()))
        });
        out
    }

    /// Like [`Terminals::open`], with the title, creator and time to keep.
    pub fn open_with(
        self: &Arc<Self>,
        id: TerminalId,
        session_id: SessionId,
        cwd: &Path,
        cols: u16,
        rows: u16,
        meta: TerminalMeta,
    ) -> Result<(), TerminalError> {
        if !size_is_valid(cols, rows) {
            return Err(TerminalError::new(
                "invalid_size",
                "the size is outside the limits",
            ));
        }
        if lock(&self.map).contains_key(&id) {
            return Err(TerminalError::new(
                "terminal_exists",
                format!("terminal {id} exists"),
            ));
        }
        if !cwd.is_dir() {
            return Err(TerminalError::new(
                "spawn_failed",
                format!("{} is not a directory", cwd.display()),
            ));
        }
        let spawn_failed = |e: &dyn std::fmt::Display| {
            TerminalError::new("spawn_failed", format!("cannot start the shell: {e}"))
        };
        let pair = native_pty_system()
            .openpty(pty_size(cols, rows))
            .map_err(|e| spawn_failed(&e))?;
        let shell = &self.config.shell;
        let mut cmd = CommandBuilder::new(&shell.program);
        cmd.args(&shell.args);
        cmd.cwd(cwd);
        for (name, value) in &meta.env {
            cmd.env(name, value);
        }
        cmd.env("TERM", "xterm-256color");
        cmd.env("COLORTERM", "truecolor");
        // A shell in a non-UTF-8 locale reads the bytes of a non-ASCII character as separate
        // keys: readline treats a byte with the high bit as a meta key. The text of the user
        // is UTF-8, so the shell must use a UTF-8 locale.
        if let Some((var, locale)) = utf8_locale_override(
            std::env::var("LC_ALL").ok().as_deref(),
            std::env::var("LC_CTYPE").ok().as_deref(),
            std::env::var("LANG").ok().as_deref(),
        ) {
            cmd.env(var, locale);
        }
        let mut child = pair
            .slave
            .spawn_command(cmd)
            .map_err(|e| spawn_failed(&e))?;
        // The shell holds the slave end now. The runner must not, or the reader never sees
        // the end of the output.
        drop(pair.slave);
        let mut reader = pair
            .master
            .try_clone_reader()
            .map_err(|e| spawn_failed(&e))?;
        let mut writer = pair.master.take_writer().map_err(|e| spawn_failed(&e))?;
        let pid = child.process_id();

        let (events, _) = broadcast::channel(STREAM_CAPACITY);
        let (input_tx, input_rx) = std_mpsc::sync_channel::<Vec<u8>>(INPUT_QUEUE);
        let terminal = Arc::new(Terminal {
            id,
            session_id,
            meta,
            core: Mutex::new(Core {
                ring: VecDeque::new(),
                end: 0,
                sizes: SizeLog::new(cols, rows),
                watchers: 0,
                idle_gen: 0,
                close_reason: None,
                finished: false,
            }),
            events,
            master: Mutex::new(pair.master),
            input: input_tx,
            pid,
            replay_bytes: self.config.replay_bytes.max(1),
            idle_timeout: self.config.idle_timeout,
            handle: self.handle.clone(),
            owner: Arc::downgrade(self),
        });
        lock(&self.map).insert(id, terminal.clone());
        {
            let mut core = lock(&terminal.core);
            terminal.start_idle_timer(&mut core);
        }

        // The writer thread: a blocked PTY must not block a caller.
        std::thread::Builder::new()
            .name(format!("term-in-{id}"))
            .spawn(move || {
                while let Ok(bytes) = input_rx.recv() {
                    if writer
                        .write_all(&bytes)
                        .and_then(|()| writer.flush())
                        .is_err()
                    {
                        break;
                    }
                }
            })
            .map_err(|e| spawn_failed(&e))?;

        // The reader thread: PTY output to the ring and the watchers.
        let (drained_tx, drained_rx) = std_mpsc::channel::<()>();
        let reader_terminal = terminal.clone();
        std::thread::Builder::new()
            .name(format!("term-out-{id}"))
            .spawn(move || {
                let mut buf = vec![0u8; 16 * 1024];
                loop {
                    match reader.read(&mut buf) {
                        Ok(0) | Err(_) => break,
                        Ok(n) => {
                            if !reader_terminal.push_output(&buf[..n]) {
                                break;
                            }
                        }
                    }
                }
                let _ = drained_tx.send(());
            })
            .map_err(|e| spawn_failed(&e))?;

        // The waiter thread: the exit of the shell.
        let waiter_terminal = terminal.clone();
        std::thread::Builder::new()
            .name(format!("term-wait-{id}"))
            .spawn(move || {
                let status = child.wait();
                // Let the reader take the last output. A background process can hold the PTY
                // open, so the wait has a limit.
                let _ = drained_rx.recv_timeout(DRAIN_GRACE);
                let code = match status {
                    Ok(s) if s.signal().is_none() => i32::try_from(s.exit_code()).ok(),
                    _ => None,
                };
                waiter_terminal.finish(code);
            })
            .map_err(|e| spawn_failed(&e))?;
        Ok(())
    }

    /// Write bytes to the PTY. The call does not block.
    pub fn input(&self, id: TerminalId, data: &[u8]) -> Result<(), TerminalError> {
        if data.len() > MAX_INPUT_BYTES {
            return Err(TerminalError::new(
                "input_too_large",
                "the input is too large",
            ));
        }
        let t = self.get(id)?;
        t.input
            .try_send(data.to_vec())
            .map_err(|_| TerminalError::new("input_failed", "the terminal does not take input"))
    }

    /// Set the PTY size. The kernel sends `SIGWINCH` when the size changes.
    pub fn resize(&self, id: TerminalId, cols: u16, rows: u16) -> Result<(), TerminalError> {
        if !size_is_valid(cols, rows) {
            return Err(TerminalError::new(
                "invalid_size",
                "the size is outside the limits",
            ));
        }
        let t = self.get(id)?;
        // The lock covers the PTY resize, the log entry and the event. So the event is in
        // order with the output events.
        let mut core = lock(&t.core);
        if core.finished || core.sizes.current() == (TerminalSize { cols, rows }) {
            return Ok(());
        }
        lock(&t.master)
            .resize(pty_size(cols, rows))
            .map_err(|e| TerminalError::new("resize_failed", e.to_string()))?;
        let offset = core.end;
        core.sizes.record(offset, cols, rows);
        let _ = t.events.send(TerminalEvent::Resize { offset, cols, rows });
        Ok(())
    }

    /// End a terminal. An unknown terminal is not an error.
    pub fn close(&self, id: TerminalId, reason: TerminalExitReason) {
        if let Ok(t) = self.get(id) {
            t.close(reason);
        }
    }

    /// End all terminals of a session (the session is archived or deleted).
    pub fn close_session(&self, session_id: SessionId) {
        let all: Vec<_> = lock(&self.map).values().cloned().collect();
        for t in all.into_iter().filter(|t| t.session_id == session_id) {
            t.close(TerminalExitReason::SessionArchived);
        }
    }

    /// End all terminals (the runner stops).
    pub fn shutdown(&self) {
        let all: Vec<_> = lock(&self.map).values().cloned().collect();
        for t in all {
            t.close(TerminalExitReason::RunnerRestarted);
        }
    }

    /// Watch a terminal. Returns the replay and the live events in one step: the live events
    /// start at the end of the replay.
    ///
    /// The runner also sends `SIGWINCH` to the shell (see [`Terminals::replay`]).
    pub fn subscribe(&self, id: TerminalId) -> Result<(Replay, Subscription), TerminalError> {
        let t = self.get(id)?;
        let (replay, events) = {
            let mut core = lock(&t.core);
            if core.finished {
                return Err(TerminalError::unknown(id));
            }
            core.watchers += 1;
            // A timer that runs now must not end the terminal.
            core.idle_gen += 1;
            (snapshot(&core), t.events.subscribe())
        };
        t.redraw();
        Ok((
            replay,
            Subscription {
                events,
                terminal: t,
            },
        ))
    }

    /// A new replay for a watcher that already has a [`Subscription`]. The live events of
    /// the subscription go on. They can hold bytes before the end of the replay: the caller
    /// skips these by their offsets.
    pub fn replay(&self, id: TerminalId) -> Result<Replay, TerminalError> {
        let t = self.get(id)?;
        let replay = {
            let core = lock(&t.core);
            if core.finished {
                return Err(TerminalError::unknown(id));
            }
            snapshot(&core)
        };
        t.redraw();
        Ok(replay)
    }

    /// The number of watchers of a terminal (for tests).
    pub fn watchers(&self, id: TerminalId) -> Option<usize> {
        self.get(id).ok().map(|t| lock(&t.core).watchers)
    }
}

/// The locale variable that a terminal shell needs. The locale of a process is the first of
/// `LC_ALL`, `LC_CTYPE` and `LANG` that is set and not empty. It returns `None` when that
/// locale is UTF-8. Else it returns a variable and a UTF-8 locale for it: `LC_ALL` when
/// `LC_ALL` is set (it hides all others), else `LC_CTYPE`, which changes only the character
/// handling and keeps the language and the other categories of the user.
pub fn utf8_locale_override(
    lc_all: Option<&str>,
    lc_ctype: Option<&str>,
    lang: Option<&str>,
) -> Option<(&'static str, &'static str)> {
    fn set(v: Option<&str>) -> Option<&str> {
        v.filter(|v| !v.is_empty())
    }
    let current = set(lc_all).or(set(lc_ctype)).or(set(lang));
    let is_utf8 = current.is_some_and(|v| {
        let v = v.to_ascii_lowercase();
        v.contains("utf-8") || v.contains("utf8")
    });
    if is_utf8 {
        return None;
    }
    let locale = if cfg!(target_os = "macos") {
        "en_US.UTF-8"
    } else {
        "C.UTF-8"
    };
    let var = if set(lc_all).is_some() {
        "LC_ALL"
    } else {
        "LC_CTYPE"
    };
    Some((var, locale))
}

fn pty_size(cols: u16, rows: u16) -> PtySize {
    PtySize {
        rows,
        cols,
        pixel_width: 0,
        pixel_height: 0,
    }
}

/// The replay of a core. When the ring dropped old bytes, the replay starts after the next
/// `\n`, so that it does not start inside a UTF-8 character or an escape sequence.
fn snapshot(core: &Core) -> Replay {
    let start = core.end - core.ring.len() as u64;
    let (a, b) = core.ring.as_slices();
    let skip = if start == 0 {
        0
    } else {
        match a.iter().chain(b.iter()).position(|&c| c == b'\n') {
            Some(i) => i + 1,
            None => core.ring.len(),
        }
    };
    let data: Vec<u8> = a.iter().chain(b.iter()).skip(skip).copied().collect();
    let offset = start + skip as u64;
    let (start_size, resizes) = core.sizes.at(offset);
    Replay {
        offset,
        data,
        start_size,
        resizes,
    }
}

impl Terminal {
    /// Add output. Returns `false` when the terminal ended.
    fn push_output(&self, bytes: &[u8]) -> bool {
        let mut core = lock(&self.core);
        if core.finished {
            return false;
        }
        let offset = core.end;
        core.ring.extend(bytes.iter().copied());
        core.end += bytes.len() as u64;
        let over = core.ring.len().saturating_sub(self.replay_bytes);
        if over > 0 {
            core.ring.drain(..over);
            let ring_start = core.end - core.ring.len() as u64;
            core.sizes.trim(ring_start);
        }
        // No receiver is a normal case.
        let _ = self.events.send(TerminalEvent::Output {
            offset,
            data: Arc::from(bytes),
        });
        true
    }

    /// The shell ended. Send the last event and forget the terminal.
    fn finish(&self, code: Option<i32>) {
        {
            let mut core = lock(&self.core);
            if core.finished {
                return;
            }
            core.finished = true;
            // Forget the terminal before the event goes out. A watcher
            // that gets `Exited` must find `unknown_terminal` at once.
            // Lock order: core, then map. No code takes them the other way.
            if let Some(owner) = self.owner.upgrade() {
                lock(&owner.map).remove(&self.id);
            }
            let reason = core.close_reason.unwrap_or(TerminalExitReason::Exited);
            let _ = self.events.send(TerminalEvent::Exited { code, reason });
        }
    }

    /// Ask the shell to end. The waiter thread sends the `Exited` event.
    fn close(&self, reason: TerminalExitReason) {
        {
            let mut core = lock(&self.core);
            if core.finished {
                return;
            }
            core.close_reason.get_or_insert(reason);
        }
        let Some(pid) = self.pid.and_then(|p| i32::try_from(p).ok()) else {
            self.finish(None);
            return;
        };
        let _ = killpg(Pid::from_raw(pid), Signal::SIGHUP);
        let id = self.id;
        let owner = self.owner.clone();
        // A shell can ignore `SIGHUP`. Kill it after a grace time.
        self.handle.spawn(async move {
            tokio::time::sleep(KILL_GRACE).await;
            let still_open = owner
                .upgrade()
                .is_some_and(|o| lock(&o.map).contains_key(&id));
            if still_open {
                let _ = killpg(Pid::from_raw(pid), Signal::SIGKILL);
            }
        });
    }

    /// Make a program in the terminal draw its screen again: send `SIGWINCH` to the
    /// foreground process group. A resize to the same size does not send it by itself.
    fn redraw(&self) {
        let pgrp = lock(&self.master)
            .process_group_leader()
            .filter(|p| *p > 0)
            .or_else(|| self.pid.and_then(|p| i32::try_from(p).ok()));
        if let Some(pgrp) = pgrp {
            let _ = killpg(Pid::from_raw(pgrp), Signal::SIGWINCH);
        }
    }

    /// Start the timer that ends the terminal when it has no watcher.
    fn start_idle_timer(self: &Arc<Self>, core: &mut Core) {
        core.idle_gen += 1;
        let generation = core.idle_gen;
        let this = Arc::downgrade(self);
        let wait = self.idle_timeout;
        self.handle.spawn(async move {
            tokio::time::sleep(wait).await;
            let Some(t) = this.upgrade() else { return };
            let due = {
                let core = lock(&t.core);
                core.watchers == 0 && core.idle_gen == generation && !core.finished
            };
            if due {
                t.close(TerminalExitReason::Timeout);
            }
        });
    }
}

#[cfg(test)]
mod locale_tests {
    use super::utf8_locale_override as f;

    #[test]
    fn a_utf8_locale_stays() {
        assert_eq!(f(None, None, Some("en_US.UTF-8")), None);
        assert_eq!(f(None, Some("C.utf8"), Some("C")), None);
        assert_eq!(f(Some("de_DE.UTF-8"), None, None), None);
    }

    #[test]
    fn a_missing_or_non_utf8_locale_gets_utf8() {
        // Without LC_ALL, only LC_CTYPE changes: the other categories stay.
        assert_eq!(f(None, None, None).map(|v| v.0), Some("LC_CTYPE"));
        assert_eq!(f(None, None, Some("C")).map(|v| v.0), Some("LC_CTYPE"));
        assert_eq!(
            f(Some(""), None, Some("POSIX")).map(|v| v.0),
            Some("LC_CTYPE")
        );
        assert_eq!(
            f(None, Some("C"), Some("fr_FR.UTF-8")).map(|v| v.0),
            Some("LC_CTYPE")
        );
        // LC_ALL wins over all others, so it must change.
        assert_eq!(
            f(Some("C"), None, Some("en_US.UTF-8")).map(|v| v.0),
            Some("LC_ALL")
        );
    }
}
