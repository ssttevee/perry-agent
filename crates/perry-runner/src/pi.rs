//! `PiBackend`: runs `pi --mode rpc` processes.
//!
//! `pi-codes` supplies the argument builder and the command types. The
//! transport lives here, because `PiRpcClient` is sequential, decodes
//! events and cannot set the binary path or the environment.

use std::collections::{HashMap, VecDeque};
use std::ffi::OsString;
use std::path::PathBuf;
use std::process::Stdio;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use pi_codes::{Mode, PiCliBuilder};
use serde_json::Value;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStdin};
use tokio::sync::{mpsc, oneshot};
use tokio::task::JoinHandle;

use crate::backend::{AgentBackend, AgentSession, EventStream, SessionConfig};
use crate::error::{Error, Result};

const STDERR_TAIL_LINES: usize = 20;

/// The default wait for the response of a pi command.
const LONG_COMMAND_TIMEOUT: Duration = Duration::from_secs(30 * 60);

/// Starts `pi --mode rpc` processes.
#[derive(Debug, Clone)]
pub struct PiBackend {
    program: PathBuf,
    extra_args: Vec<OsString>,
    command_timeout: Duration,
}

impl PiBackend {
    /// Use the given pi executable.
    pub fn new(program: impl Into<PathBuf>) -> Self {
        Self {
            program: program.into(),
            extra_args: Vec::new(),
            command_timeout: LONG_COMMAND_TIMEOUT,
        }
    }

    /// Use `PERRY_PI_BIN` when it is set, else `pi` from `PATH`.
    pub fn from_env() -> Self {
        Self::new(std::env::var_os("PERRY_PI_BIN").unwrap_or_else(|| "pi".into()))
    }

    /// Add arguments after the standard flags.
    pub fn with_extra_args<I, S>(mut self, args: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: Into<OsString>,
    {
        self.extra_args.extend(args.into_iter().map(Into::into));
        self
    }

    /// Set how long `send` waits for a response (default 30 minutes: a compaction or a user
    /// bash command ends only when its work ends).
    pub fn with_command_timeout(mut self, timeout: Duration) -> Self {
        self.command_timeout = timeout;
        self
    }

    /// The arguments (without the program) for a session.
    pub fn args_for(&self, config: &SessionConfig) -> Vec<OsString> {
        let mut builder = PiCliBuilder::new().mode(Mode::Rpc).approve(true);
        if config.no_session {
            builder = builder.no_session(true);
        } else {
            builder = builder.session_dir(&config.session_dir);
            if let Some(file) = &config.session_file {
                builder = builder.session(file.to_string_lossy().into_owned());
            } else if let Some(id) = &config.session_id {
                builder = builder.session_id(id.clone());
                if let Some(source) = &config.fork_from {
                    builder = builder.fork(source.to_string_lossy().into_owned());
                }
            }
        }
        if let Some(model) = &config.model {
            builder = builder.model(model.clone());
        }
        builder
            .extra_args(self.extra_args.iter().cloned())
            .extra_args(config.extra_args.iter().cloned())
            .assembled_args()
    }
}

impl AgentBackend for PiBackend {
    type Session = PiSession;

    async fn start(&self, config: &SessionConfig) -> Result<(PiSession, EventStream)> {
        let mut cmd = tokio::process::Command::new(&self.program);
        cmd.args(self.args_for(config))
            .current_dir(&config.cwd)
            .envs(&config.env)
            .envs(config.env_hook.iter().flat_map(|h| (h.0)()))
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        let mut child = cmd.spawn().map_err(Error::Spawn)?;
        let pid = child.id();
        let stdin = child.stdin.take().expect("piped stdin");
        let stdout = child.stdout.take().expect("piped stdout");
        let stderr = child.stderr.take().expect("piped stderr");

        let pending = Arc::new(Mutex::new(Pending::default()));
        let stderr_tail = Arc::new(Mutex::new(VecDeque::new()));
        let (events_tx, events_rx) = mpsc::unbounded_channel();

        let reader = tokio::spawn(read_stdout(
            stdout,
            pending.clone(),
            events_tx,
            stderr_tail.clone(),
        ));
        let stderr_task = tokio::spawn(read_stderr(stderr, stderr_tail.clone()));

        let session = PiSession {
            stdin: tokio::sync::Mutex::new(Some(stdin)),
            pending,
            child: tokio::sync::Mutex::new(child),
            pid,
            next_id: AtomicU64::new(1),
            command_timeout: self.command_timeout,
            stderr_tail,
            tasks: Mutex::new(Some((reader, stderr_task))),
        };
        Ok((session, events_rx))
    }
}

#[derive(Default)]
struct Pending {
    closed: bool,
    waiters: HashMap<String, Waiter>,
}

enum Waiter {
    /// A caller waits for the response.
    Waiting(oneshot::Sender<Result<Value>>),
    /// The caller gave up (timeout or cancel). The id stays reserved until
    /// the late response arrives, so a new command cannot get the wrong response.
    Abandoned,
}

/// Marks the waiter as abandoned when the `send` future ends without a response.
struct WaiterGuard<'a> {
    pending: &'a Mutex<Pending>,
    id: &'a str,
    armed: bool,
}

impl Drop for WaiterGuard<'_> {
    fn drop(&mut self) {
        if self.armed
            && let Some(w) = self
                .pending
                .lock()
                .expect("pending lock")
                .waiters
                .get_mut(self.id)
        {
            *w = Waiter::Abandoned;
        }
    }
}

type StderrTail = Arc<Mutex<VecDeque<String>>>;

/// One running `pi --mode rpc` process.
pub struct PiSession {
    stdin: tokio::sync::Mutex<Option<ChildStdin>>,
    pending: Arc<Mutex<Pending>>,
    child: tokio::sync::Mutex<Child>,
    pid: Option<u32>,
    next_id: AtomicU64,
    command_timeout: Duration,
    stderr_tail: StderrTail,
    tasks: Mutex<Option<(JoinHandle<()>, JoinHandle<()>)>>,
}

fn tail_text(tail: &StderrTail) -> String {
    let tail = tail.lock().expect("stderr tail lock");
    tail.iter().cloned().collect::<Vec<_>>().join(" | ")
}

impl PiSession {
    async fn write_line(&self, value: &Value) -> Result<()> {
        let mut line = serde_json::to_vec(value)?;
        line.push(b'\n');
        let mut guard = self.stdin.lock().await;
        let stdin = guard
            .as_mut()
            .ok_or_else(|| Error::ProcessExited(tail_text(&self.stderr_tail)))?;
        // One write call per record under the lock: records never interleave.
        stdin.write_all(&line).await?;
        stdin.flush().await?;
        Ok(())
    }
}

impl AgentSession for PiSession {
    async fn send(&self, mut command: Value) -> Result<Value> {
        let obj = command
            .as_object_mut()
            .ok_or_else(|| Error::InvalidCommand("a command must be a JSON object".into()))?;
        if !obj.get("type").is_some_and(Value::is_string) {
            return Err(Error::InvalidCommand("the command has no `type`".into()));
        }
        let id = match obj.get("id").and_then(Value::as_str) {
            Some(id) => id.to_owned(),
            None => {
                let id = format!("perry-{}", self.next_id.fetch_add(1, Ordering::Relaxed));
                obj.insert("id".into(), Value::String(id.clone()));
                id
            }
        };
        let (tx, rx) = oneshot::channel();
        {
            let mut pending = self.pending.lock().expect("pending lock");
            if pending.closed {
                return Err(Error::ProcessExited(tail_text(&self.stderr_tail)));
            }
            if pending.waiters.contains_key(&id) {
                return Err(Error::DuplicateCommandId(id));
            }
            pending.waiters.insert(id.clone(), Waiter::Waiting(tx));
        }
        let mut guard = WaiterGuard {
            pending: &self.pending,
            id: &id,
            armed: true,
        };
        if let Err(e) = self.write_line(&command).await {
            // Nothing reached pi, so the id is free again.
            guard.armed = false;
            self.pending
                .lock()
                .expect("pending lock")
                .waiters
                .remove(&id);
            return Err(e);
        }
        match tokio::time::timeout(self.command_timeout, rx).await {
            Ok(Ok(result)) => {
                guard.armed = false;
                result
            }
            Ok(Err(_)) => {
                guard.armed = false;
                Err(Error::ProcessExited(tail_text(&self.stderr_tail)))
            }
            Err(_) => Err(Error::Timeout(id.clone())),
        }
    }

    async fn send_ui_response(&self, response: Value) -> Result<()> {
        if response.get("type").and_then(Value::as_str) != Some("extension_ui_response") {
            return Err(Error::InvalidCommand(
                "type must be `extension_ui_response`".into(),
            ));
        }
        self.write_line(&response).await
    }

    async fn stop(&self, grace: Duration) -> Result<()> {
        // Closing stdin asks pi for an orderly shutdown.
        self.stdin.lock().await.take();
        let mut child = self.child.lock().await;
        if tokio::time::timeout(grace, child.wait()).await.is_err() {
            tracing::debug!(pid = ?self.pid, "pi did not exit after stdin close, sending SIGTERM");
            send_sigterm(self.pid);
            if tokio::time::timeout(grace, child.wait()).await.is_err() {
                tracing::warn!(pid = ?self.pid, "pi did not exit after SIGTERM, killing it");
                let _ = child.kill().await;
            }
        }
        drop(child);
        let tasks = self.tasks.lock().expect("tasks lock").take();
        if let Some((reader, stderr)) = tasks {
            // Let the reader drain what the process wrote. Then stop both tasks.
            let mut reader = reader;
            if tokio::time::timeout(Duration::from_secs(1), &mut reader)
                .await
                .is_err()
            {
                reader.abort();
            }
            stderr.abort();
        }
        Ok(())
    }
}

#[cfg(unix)]
fn send_sigterm(pid: Option<u32>) {
    use nix::sys::signal::{Signal, kill};
    use nix::unistd::Pid;
    if let Some(pid) = pid.and_then(|p| i32::try_from(p).ok()) {
        let _ = kill(Pid::from_raw(pid), Signal::SIGTERM);
    }
}

#[cfg(not(unix))]
fn send_sigterm(_pid: Option<u32>) {}

async fn read_stdout(
    stdout: tokio::process::ChildStdout,
    pending: Arc<Mutex<Pending>>,
    events: mpsc::UnboundedSender<Value>,
    stderr_tail: StderrTail,
) {
    let mut reader = BufReader::new(stdout);
    let mut buf = Vec::new();
    loop {
        buf.clear();
        // Strict JSONL: split on LF only (never on U+2028 or U+2029).
        match reader.read_until(b'\n', &mut buf).await {
            Ok(0) => break,
            Ok(_) => {}
            Err(e) => {
                tracing::warn!(error = %e, "error while reading pi stdout");
                break;
            }
        }
        if buf.last() == Some(&b'\n') {
            buf.pop();
        }
        if buf.last() == Some(&b'\r') {
            buf.pop();
        }
        if buf.iter().all(u8::is_ascii_whitespace) {
            continue;
        }
        let value: Value = match serde_json::from_slice(&buf) {
            Ok(v) => v,
            Err(e) => {
                tracing::warn!(error = %e, "ignoring a pi stdout line that is not JSON");
                continue;
            }
        };
        if value.get("type").and_then(Value::as_str) == Some("response") {
            let waiter = value
                .get("id")
                .and_then(Value::as_str)
                .and_then(|id| pending.lock().expect("pending lock").waiters.remove(id));
            match waiter {
                Some(Waiter::Waiting(tx)) => {
                    let _ = tx.send(Ok(value));
                }
                Some(Waiter::Abandoned) => {
                    tracing::debug!(response = %value, "late response dropped");
                }
                None => tracing::warn!(response = %value, "response without a waiting command"),
            }
            continue;
        }
        if events.send(value).is_err() {
            // Nobody listens any more. Keep reading so pi does not stall.
        }
    }
    let waiters = {
        let mut pending = pending.lock().expect("pending lock");
        pending.closed = true;
        std::mem::take(&mut pending.waiters)
    };
    // Give the stderr task a moment to record the last lines of the process.
    tokio::task::yield_now().await;
    let tail = tail_text(&stderr_tail);
    for (_, waiter) in waiters {
        if let Waiter::Waiting(tx) = waiter {
            let _ = tx.send(Err(Error::ProcessExited(tail.clone())));
        }
    }
}

async fn read_stderr(stderr: tokio::process::ChildStderr, tail: StderrTail) {
    let mut lines = BufReader::new(stderr).split(b'\n');
    while let Ok(Some(line)) = lines.next_segment().await {
        let text = String::from_utf8_lossy(&line).trim_end().to_owned();
        if text.is_empty() {
            continue;
        }
        tracing::debug!(target: "perry_runner::pi_stderr", "{text}");
        let mut tail = tail.lock().expect("stderr tail lock");
        if tail.len() == STDERR_TAIL_LINES {
            tail.pop_front();
        }
        tail.push_back(text);
    }
}

/// Find the pi session file of a pi session id in a session directory. Pi names the files
/// `<timestamp>_<id>.jsonl`. Returns `None` when there is no such file. More than one file
/// is an error, because the runner cannot know which one is right.
pub async fn find_session_file(dir: &std::path::Path, id: &str) -> Result<Option<PathBuf>> {
    let suffix = format!("_{id}.jsonl");
    let mut found: Option<PathBuf> = None;
    let mut entries = match tokio::fs::read_dir(dir).await {
        Ok(entries) => entries,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e.into()),
    };
    while let Some(entry) = entries.next_entry().await? {
        if !entry.file_name().to_string_lossy().ends_with(&suffix) {
            continue;
        }
        if found.replace(entry.path()).is_some() {
            return Err(Error::InvalidCommand(format!(
                "more than one session file for the pi session id `{id}`"
            )));
        }
    }
    Ok(found)
}

#[cfg(test)]
mod find_tests {
    use super::*;

    #[tokio::test]
    async fn finds_the_file_of_an_id_and_only_that_one() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(find_session_file(dir.path(), "a").await.unwrap(), None);
        std::fs::write(dir.path().join("2026_a.jsonl"), "").unwrap();
        std::fs::write(dir.path().join("2026_ba.jsonl"), "").unwrap();
        std::fs::write(dir.path().join("2026_a.jsonl.tmp"), "").unwrap();
        let found = find_session_file(dir.path(), "a").await.unwrap();
        assert_eq!(found, Some(dir.path().join("2026_a.jsonl")));
        std::fs::write(dir.path().join("2027_a.jsonl"), "").unwrap();
        assert!(find_session_file(dir.path(), "a").await.is_err());
        let missing = dir.path().join("none");
        assert_eq!(find_session_file(&missing, "a").await.unwrap(), None);
    }
}
