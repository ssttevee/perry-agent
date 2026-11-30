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
use perry_protocol::terminal::{MAX_INPUT_BYTES, encode, size_is_valid};
use perry_protocol::{RequestId, SessionId, TerminalExitReason, TerminalId, WorkspaceId};
use portable_pty::{ChildKiller, CommandBuilder, MasterPty, PtySize, native_pty_system};

use crate::conn::Tx;
use crate::exec::ShellSpec;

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

#[derive(Default)]
struct Buffer {
    bytes: VecDeque<u8>,
    /// The offset of the first kept byte.
    start: u64,
    subscribed: bool,
}

impl Buffer {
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
    ) -> Result<(), TerminalError> {
        if !size_is_valid(cols, rows) {
            return Err(TerminalError::new("invalid_size", "bad terminal size"));
        }
        if lock(&self.map).contains_key(&id) {
            return Err(TerminalError::new("exists", "the terminal exists"));
        }
        let pair = native_pty_system()
            .openpty(PtySize {
                rows,
                cols,
                pixel_width: 0,
                pixel_height: 0,
            })
            .map_err(|e| TerminalError::new("spawn_failed", format!("openpty: {e}")))?;
        let (program, args) = shell.terminal_command();
        let mut cmd = CommandBuilder::new(program);
        cmd.args(args);
        cmd.cwd(checkout);
        cmd.env("TERM", "xterm-256color");
        cmd.env("COLORTERM", "truecolor");
        let mut child = pair.slave.spawn_command(cmd).map_err(|e| {
            TerminalError::new("spawn_failed", format!("cannot start the shell: {e}"))
        })?;
        drop(pair.slave);
        let killer = child.clone_killer();
        let mut reader = pair
            .master
            .try_clone_reader()
            .map_err(|e| TerminalError::new("spawn_failed", format!("pty reader: {e}")))?;
        let mut writer = pair
            .master
            .take_writer()
            .map_err(|e| TerminalError::new("spawn_failed", format!("pty writer: {e}")))?;
        let (input_tx, input_rx) = std_mpsc::sync_channel::<Vec<u8>>(INPUT_QUEUE);
        let term = Arc::new(Terminal {
            workspace_id,
            session_id,
            buffer: Mutex::new(Buffer::default()),
            input: input_tx,
            master: Mutex::new(pair.master),
            killer: Mutex::new(killer),
            end: AtomicU8::new(END_EXITED),
            tx,
        });
        lock(&self.map).insert(id, Arc::clone(&term));

        // Input thread: it ends when the terminal is dropped (the channel closes).
        std::thread::spawn(move || {
            while let Ok(bytes) = input_rx.recv() {
                if writer
                    .write_all(&bytes)
                    .and_then(|()| writer.flush())
                    .is_err()
                {
                    break;
                }
            }
        });

        // Output thread.
        let (done_tx, done_rx) = std_mpsc::channel::<()>();
        let out_term = Arc::clone(&term);
        std::thread::spawn(move || {
            let mut buf = vec![0u8; 8192];
            loop {
                match reader.read(&mut buf) {
                    Ok(0) | Err(_) => break,
                    Ok(n) => out_term.push_output(id, &buf[..n]),
                }
            }
            let _ = done_tx.send(());
        });

        // Waiter thread: it reports the exit.
        let map = Arc::clone(&self.map);
        let wait_term = term;
        std::thread::spawn(move || {
            let status = child.wait();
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
        if let Ok(term) = self.get(id) {
            let _ = lock(&term.master).resize(PtySize {
                rows,
                cols,
                pixel_width: 0,
                pixel_height: 0,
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
        term.tx.send(ExecutorToServer::TerminalReplay {
            id: req,
            terminal_id: id,
            offset: buffer.start,
            data: encode(&data),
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
