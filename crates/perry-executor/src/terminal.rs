//! Terminals: a shell on a PTY in a checkout, with a replay buffer.
//!
//! A terminal lives as long as the connection to the server. Each terminal holds the sender of
//! the connection that opened it. So the output of an old terminal cannot reach a new
//! connection. [`Terminals::kill_all`] ends all terminals when the connection is lost.

use std::collections::{HashMap, VecDeque};
use std::io::{Read, Write};
use std::path::Path;
use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::mpsc as std_mpsc;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use perry_protocol::executor::ExecutorToServer;
use perry_protocol::terminal::{MAX_INPUT_BYTES, SizeLog, TerminalSize, encode, size_is_valid};
use perry_protocol::{RequestId, SessionId, TerminalExitReason, TerminalId, WorkspaceId};
use portable_pty::{Child, ChildKiller, CommandBuilder, MasterPty, PtySize, native_pty_system};

use crate::conn::Tx;
use crate::exec::{ChildEnv, ShellSpec};

/// The number of output bytes that a terminal keeps for a replay.
pub const REPLAY_BYTES: usize = 512 * 1024;

/// How long the exit of a shell waits for the end of the output.
const DRAIN_GRACE: Duration = Duration::from_secs(1);

/// The most queued input messages for one terminal.
const INPUT_QUEUE: usize = 1024;

/// An error of a terminal call. `code` is the code of the `error` message.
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
}

// How a terminal ends, as the waiter thread reports it.
const END_EXITED: u8 = 0;
const END_CLOSED: u8 = 1;
const END_ARCHIVED: u8 = 2;
const END_SILENT: u8 = 3;

struct Buffer {
    bytes: VecDeque<u8>,
    /// The offset of the first kept byte.
    start: u64,
    subscribed: bool,
    /// The PTY sizes: the size at `start` and the resizes after it.
    sizes: SizeLog,
}

impl Buffer {
    fn new(cols: u16, rows: u16) -> Self {
        Self {
            bytes: VecDeque::new(),
            start: 0,
            subscribed: false,
            sizes: SizeLog::new(cols, rows),
        }
    }

    fn end(&self) -> u64 {
        self.start + self.bytes.len() as u64
    }
}

struct Terminal {
    workspace_id: WorkspaceId,
    session_id: SessionId,
    buffer: Mutex<Buffer>,
    input: std_mpsc::SyncSender<Vec<u8>>,
    master: Mutex<Box<dyn MasterPty + Send>>,
    killer: Mutex<Box<dyn ChildKiller + Send + Sync>>,
    end: AtomicU8,
    tx: Tx,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|p| p.into_inner())
}

/// All terminals of the connection.
#[derive(Default)]
pub struct Terminals {
    map: Arc<Mutex<HashMap<TerminalId, Arc<Terminal>>>>,
}

impl Terminals {
    pub fn new() -> Self {
        Self::default()
    }

    /// Start a shell in `checkout`.
    #[allow(clippy::too_many_arguments)]
    pub fn open(
        &self,
        tx: Tx,
        shell: &ShellSpec,
        checkout: &Path,
        id: TerminalId,
        workspace_id: WorkspaceId,
        session_id: SessionId,
        cols: u16,
        rows: u16,
        env: &ChildEnv,
    ) -> Result<(), TerminalError> {
        if !size_is_valid(cols, rows) {
            return Err(TerminalError::new("invalid_size", "bad terminal size"));
        }
        if lock(&self.map).contains_key(&id) {
            return Err(TerminalError::new("exists", "the terminal exists"));
        }
        let SpawnedPty {
            master,
            mut child,
            mut reader,
            mut writer,
        } = spawn_pty(shell, checkout, cols, rows, env)?;
        let killer = child.clone_killer();
        let (input_tx, input_rx) = std_mpsc::sync_channel::<Vec<u8>>(INPUT_QUEUE);
        let term = Arc::new(Terminal {
            workspace_id,
            session_id,
            buffer: Mutex::new(Buffer::new(cols, rows)),
            input: input_tx,
            master: Mutex::new(master),
            killer: Mutex::new(killer),
            end: AtomicU8::new(END_EXITED),
            tx,
        });
        lock(&self.map).insert(id, Arc::clone(&term));

        // Input thread: it ends when the terminal is dropped (the channel closes).
        std::thread::spawn(move || {
            while let Ok(bytes) = input_rx.recv() {
                tracing::debug!(terminal = %id, bytes = bytes.len(), "terminal input write");
                if let Err(e) = writer.write_all(&bytes).and_then(|()| writer.flush()) {
                    tracing::debug!(terminal = %id, "terminal input write failed: {e}");
                    break;
                }
            }
        });

        // Output thread.
        let (done_tx, done_rx) = std_mpsc::channel::<()>();
        let out_term = Arc::clone(&term);
        let reply_tx = term.input.clone();
        std::thread::spawn(move || {
            let mut first = true;
            read_output(
                &mut reader,
                |bytes| {
                    if first {
                        first = false;
                        tracing::debug!(terminal = %id, bytes = bytes.len(), "terminal first output");
                    }
                    out_term.push_output(id, bytes);
                },
                |reply| {
                    tracing::debug!(terminal = %id, "answer the cursor query of the terminal");
                    // A blocking send on a short thread: a full queue must not drop the reply.
                    let tx = reply_tx.clone();
                    let reply = reply.to_vec();
                    std::thread::spawn(move || {
                        let _ = tx.send(reply);
                    });
                },
            );
            let _ = done_tx.send(());
        });

        // Waiter thread: it reports the exit.
        let map = Arc::clone(&self.map);
        let wait_term = term;
        std::thread::spawn(move || {
            let status = child.wait();
            tracing::debug!(terminal = %id, "terminal shell exited: {status:?}");
            let _ = done_rx.recv_timeout(DRAIN_GRACE);
            lock(&map).remove(&id);
            let reason = match wait_term.end.load(Ordering::SeqCst) {
                END_CLOSED => TerminalExitReason::Closed,
                END_ARCHIVED => TerminalExitReason::SessionArchived,
                END_SILENT => return,
                _ => TerminalExitReason::Exited,
            };
            let code = match (&status, reason) {
                (Ok(s), TerminalExitReason::Exited) => Some(s.exit_code() as i32),
                _ => None,
            };
            wait_term.tx.send(ExecutorToServer::TerminalExited {
                terminal_id: id,
                code,
                reason,
            });
        });
        Ok(())
    }

    fn get(&self, id: TerminalId) -> Result<Arc<Terminal>, TerminalError> {
        lock(&self.map)
            .get(&id)
            .cloned()
            .ok_or_else(|| TerminalError::new("unknown_terminal", format!("unknown terminal {id}")))
    }

    /// Write bytes to the shell. Input that is too large or arrives too fast is dropped.
    pub fn input(&self, id: TerminalId, bytes: Vec<u8>) {
        if bytes.len() > MAX_INPUT_BYTES {
            return;
        }
        if let Ok(term) = self.get(id) {
            let _ = term.input.try_send(bytes);
        }
    }

    pub fn resize(&self, id: TerminalId, cols: u16, rows: u16) {
        if !size_is_valid(cols, rows) {
            return;
        }
        let Ok(term) = self.get(id) else { return };
        // The buffer lock covers the PTY resize, the log entry and the message. So the message
        // is in order with the output messages.
        let mut buffer = lock(&term.buffer);
        if buffer.sizes.current() == (TerminalSize { cols, rows }) {
            return;
        }
        let resized = lock(&term.master).resize(PtySize {
            rows,
            cols,
            pixel_width: 0,
            pixel_height: 0,
        });
        if resized.is_err() {
            return;
        }
        let offset = buffer.end();
        buffer.sizes.record(offset, cols, rows);
        if buffer.subscribed {
            term.tx.send(ExecutorToServer::TerminalResized {
                terminal_id: id,
                offset,
                cols,
                rows,
            });
        }
    }

    /// Stop the shell of a terminal. An unknown terminal is not an error.
    pub fn close(&self, id: TerminalId) {
        if let Ok(term) = self.get(id) {
            term.end.store(END_CLOSED, Ordering::SeqCst);
            let _ = lock(&term.killer).kill();
        }
    }

    /// Start the live output and send the replay as the answer to request `req`. The replay is
    /// sent under the buffer lock, so no live byte comes before it.
    pub fn subscribe(&self, req: RequestId, id: TerminalId) -> Result<(), TerminalError> {
        let term = self.get(id)?;
        let mut buffer = lock(&term.buffer);
        buffer.subscribed = true;
        let data: Vec<u8> = buffer.bytes.iter().copied().collect();
        let (start_size, resizes) = buffer.sizes.at(buffer.start);
        term.tx.send(ExecutorToServer::TerminalReplay {
            id: req,
            terminal_id: id,
            offset: buffer.start,
            data: encode(&data),
            start_size: Some(start_size),
            resizes,
        });
        Ok(())
    }

    pub fn unsubscribe(&self, id: TerminalId) {
        if let Ok(term) = self.get(id) {
            lock(&term.buffer).subscribed = false;
        }
    }

    /// Stop the terminals of a session (its checkout goes away).
    pub fn close_session(&self, ws: WorkspaceId, session: SessionId) {
        let terms: Vec<_> = lock(&self.map)
            .values()
            .filter(|t| t.workspace_id == ws && t.session_id == session)
            .cloned()
            .collect();
        for term in terms {
            term.end.store(END_ARCHIVED, Ordering::SeqCst);
            let _ = lock(&term.killer).kill();
        }
    }

    /// Kill all terminals without a message. The connection is gone.
    pub fn kill_all(&self) {
        let terms: Vec<_> = lock(&self.map).drain().map(|(_, t)| t).collect();
        for term in terms {
            term.end.store(END_SILENT, Ordering::SeqCst);
            let _ = lock(&term.killer).kill();
        }
    }

    pub fn len(&self) -> usize {
        lock(&self.map).len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

impl Terminal {
    /// Keep the bytes, and send them when the server watches. One lock covers both, so that a
    /// byte is in the replay or in the live stream, never in both.
    fn push_output(&self, id: TerminalId, bytes: &[u8]) {
        let mut buffer = lock(&self.buffer);
        let offset = buffer.end();
        buffer.bytes.extend(bytes);
        while buffer.bytes.len() > REPLAY_BYTES {
            let drop_n = buffer.bytes.len() - REPLAY_BYTES;
            buffer.bytes.drain(..drop_n);
            buffer.start += drop_n as u64;
            let start = buffer.start;
            buffer.sizes.trim(start);
        }
        if buffer.subscribed {
            self.tx.send(ExecutorToServer::TerminalOutput {
                terminal_id: id,
                offset,
                data: encode(bytes),
            });
        }
    }
}

/// What [`spawn_pty`] returns.
pub struct SpawnedPty {
    pub master: Box<dyn MasterPty + Send>,
    pub child: Box<dyn Child + Send + Sync>,
    pub reader: Box<dyn Read + Send>,
    pub writer: Box<dyn Write + Send>,
}

/// Start the terminal shell of `shell` on a new PTY in `cwd`. `Terminals::open` and
/// `perry-executor pty-check` both use this function.
pub fn spawn_pty(
    shell: &ShellSpec,
    cwd: &Path,
    cols: u16,
    rows: u16,
    env: &ChildEnv,
) -> Result<SpawnedPty, TerminalError> {
    let pair = native_pty_system()
        .openpty(PtySize {
            rows,
            cols,
            pixel_width: 0,
            pixel_height: 0,
        })
        .map_err(|e| TerminalError::new("spawn_failed", format!("openpty: {e}")))?;
    let (program, args) = shell.terminal_command();
    tracing::debug!(
        %program, ?args, cwd = %cwd.display(), cols, rows,
        "open a terminal"
    );
    let mut cmd = CommandBuilder::new(&program);
    cmd.args(&args);
    cmd.cwd(cwd);
    // The order is the same as for a command: the settings, then `[env]`, then the cache dir.
    for (key, value) in &env.settings {
        cmd.env(key, value);
    }
    for (key, value) in shell.child_env() {
        cmd.env(key, value);
    }
    if let Some(cache) = &env.cache_dir {
        cmd.env(crate::config::CACHE_ENV, crate::exec::cache_dir_text(cache));
    }
    cmd.env("TERM", "xterm-256color");
    cmd.env("COLORTERM", "truecolor");
    // Get the reader and the writer before the shell starts. Then no output of the shell can
    // be lost, and a ConPTY start query can be answered at once.
    let reader = pair
        .master
        .try_clone_reader()
        .map_err(|e| TerminalError::new("spawn_failed", format!("pty reader: {e}")))?;
    let writer = pair
        .master
        .take_writer()
        .map_err(|e| TerminalError::new("spawn_failed", format!("pty writer: {e}")))?;
    let child = pair
        .slave
        .spawn_command(cmd)
        .map_err(|e| TerminalError::new("spawn_failed", format!("cannot start the shell: {e}")))?;
    drop(pair.slave);
    Ok(SpawnedPty {
        master: pair.master,
        child,
        reader,
        writer,
    })
}

/// The cursor position query that ConPTY sends at start (DSR, `ESC [ 6 n`).
const CURSOR_QUERY: &[u8] = b"\x1b[6n";
/// The answer: the cursor is at row 1, column 1.
const CURSOR_REPLY: &[u8] = b"\x1b[1;1R";

/// Find the first cursor query in a stream of chunks, also when a chunk splits it. It removes
/// the query from the stream: the terminal of the browser must not answer it a second time.
#[derive(Default)]
pub struct CursorQueryFilter {
    /// The end of the last chunk, if it can be the start of the query.
    held: Vec<u8>,
    done: bool,
}

impl CursorQueryFilter {
    /// Returns the bytes to pass on, and `true` once when the query was found. After the query
    /// the filter passes all bytes on unchanged. Call [`Self::finish`] at the end of the stream.
    pub fn feed(&mut self, chunk: &[u8]) -> (Vec<u8>, bool) {
        if self.done {
            return (chunk.to_vec(), false);
        }
        let mut data = std::mem::take(&mut self.held);
        data.extend_from_slice(chunk);
        if let Some(pos) = data
            .windows(CURSOR_QUERY.len())
            .position(|w| w == CURSOR_QUERY)
        {
            self.done = true;
            data.drain(pos..pos + CURSOR_QUERY.len());
            return (data, true);
        }
        // Hold back the longest end that can still become the query.
        let keep = (1..CURSOR_QUERY.len())
            .rev()
            .find(|&n| data.len() >= n && data.ends_with(&CURSOR_QUERY[..n]))
            .unwrap_or(0);
        self.held = data.split_off(data.len() - keep);
        (data, false)
    }

    /// The bytes that the filter still holds at the end of the stream.
    pub fn finish(&mut self) -> Vec<u8> {
        std::mem::take(&mut self.held)
    }
}

/// Read the PTY until it ends. `sink` gets each chunk. `reply` gets the bytes to write to the
/// PTY when a program asks for the cursor position. Only Windows ConPTY asks at start, and it
/// waits for the answer. On other systems the reply is off: the terminal of the browser
/// answers there.
pub fn read_output(
    reader: &mut dyn Read,
    mut sink: impl FnMut(&[u8]),
    mut reply: impl FnMut(&[u8]),
) {
    read_output_with(reader, cfg!(windows), &mut sink, &mut reply);
}

/// [`read_output`] with an explicit switch for the cursor reply.
pub fn read_output_with(
    reader: &mut dyn Read,
    answer_cursor_query: bool,
    sink: &mut dyn FnMut(&[u8]),
    reply: &mut dyn FnMut(&[u8]),
) {
    let mut filter = CursorQueryFilter::default();
    let mut buf = vec![0u8; 8192];
    loop {
        match reader.read(&mut buf) {
            Ok(0) => {
                tracing::debug!("terminal output ended");
                break;
            }
            Err(e) => {
                tracing::debug!("terminal output read failed: {e}");
                break;
            }
            Ok(n) => {
                if answer_cursor_query {
                    let (out, found) = filter.feed(&buf[..n]);
                    if found {
                        reply(CURSOR_REPLY);
                    }
                    if !out.is_empty() {
                        sink(&out);
                    }
                } else {
                    sink(&buf[..n]);
                }
            }
        }
    }
    let rest = filter.finish();
    if !rest.is_empty() {
        sink(&rest);
    }
}

#[cfg(test)]
mod scanner_tests {
    use super::*;

    #[test]
    fn removes_a_whole_query() {
        let mut f = CursorQueryFilter::default();
        assert_eq!(f.feed(b"abc\x1b[6ndef"), (b"abcdef".to_vec(), true));
        assert_eq!(f.feed(b"\x1b[6n"), (b"\x1b[6n".to_vec(), false));
    }

    #[test]
    fn removes_a_split_query() {
        let mut f = CursorQueryFilter::default();
        assert_eq!(f.feed(b"x\x1b["), (b"x".to_vec(), false));
        assert_eq!(f.feed(b"6ny"), (b"y".to_vec(), true));
    }

    #[test]
    fn keeps_other_sequences_and_flushes_the_end() {
        let mut f = CursorQueryFilter::default();
        assert_eq!(
            f.feed(b"\x1b[5n\x1b[6m"),
            (b"\x1b[5n\x1b[6m".to_vec(), false)
        );
        assert_eq!(f.feed(b"ok\x1b"), (b"ok".to_vec(), false));
        assert_eq!(f.finish(), b"\x1b".to_vec());
    }

    #[test]
    fn reply_is_sent_once_when_on_and_never_when_off() {
        let data = b"\x1b[6n\x1b[6n";
        for (on, want) in [(true, 1), (false, 0)] {
            let mut replies = 0;
            let mut got = Vec::new();
            read_output_with(
                &mut &data[..],
                on,
                &mut |b| got.extend_from_slice(b),
                &mut |r| {
                    assert_eq!(r, b"\x1b[1;1R");
                    replies += 1;
                },
            );
            assert_eq!(replies, want);
            let want_out: &[u8] = if on { b"\x1b[6n" } else { data };
            assert_eq!(got, want_out);
        }
    }
}
