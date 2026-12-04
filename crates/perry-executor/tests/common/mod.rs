//! A fake Perry server (HTTP enroll and the executor WebSocket) and a fake home runner.
#![allow(dead_code)]

use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use ed25519_dalek::{Signature, Verifier, VerifyingKey};
use futures_util::{SinkExt, StreamExt};
use perry_executor::config::Config;
use perry_executor::enroll::{EnrollOptions, enroll};
use perry_executor::exec::ShellSpec;
use perry_executor::runtime::Runtime;
use perry_executor::tls::TlsOptions;
use perry_protocol::executor::{
    EXECUTOR_PROTOCOL_VERSION, ExecutorCapabilities, ExecutorToServer, ForcedFile,
    ServerToExecutor, signing_payload, split_chunks,
};
use perry_protocol::rest::{EnrollExecutorRequest, EnrollExecutorResponse};
use perry_protocol::{ExecutorId, RequestId, SessionId, WorkspaceId};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::mpsc;
use tokio_tungstenite::tungstenite::Message;

pub const TOKEN: &str = "tok-1";
pub const WAIT: Duration = Duration::from_secs(60);

#[derive(Default)]
pub struct State {
    pub enrolled: Option<(ExecutorId, VerifyingKey, EnrollExecutorRequest)>,
    pub rejected: usize,
}

/// One authenticated executor connection.
pub struct Conn {
    pub hello_caps: ExecutorCapabilities,
    pub hello_version: String,
    tx: mpsc::UnboundedSender<Message>,
    pub rx: mpsc::UnboundedReceiver<ExecutorToServer>,
    next_id: u64,
}

impl Conn {
    pub fn send(&self, msg: &ServerToExecutor) {
        let _ = self
            .tx
            .send(Message::text(serde_json::to_string(msg).unwrap()));
    }

    /// Close the socket from the server side.
    pub fn close(&self) {
        let _ = self.tx.send(Message::Close(None));
    }

    pub fn id(&mut self) -> RequestId {
        self.next_id += 1;
        RequestId(self.next_id)
    }

    /// The next message, with a timeout.
    pub async fn recv(&mut self) -> ExecutorToServer {
        tokio::time::timeout(WAIT, self.rx.recv())
            .await
            .expect("timeout while waiting for the executor")
            .expect("the executor connection closed")
    }

    /// Wait until the connection ends.
    pub async fn closed(&mut self) {
        tokio::time::timeout(WAIT, async { while self.rx.recv().await.is_some() {} })
            .await
            .expect("the connection did not close");
    }
}

pub struct Fake {
    pub url: String,
    pub state: Arc<Mutex<State>>,
    conns: mpsc::UnboundedReceiver<Conn>,
}

impl Fake {
    pub async fn start() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr: SocketAddr = listener.local_addr().unwrap();
        let state = Arc::new(Mutex::new(State::default()));
        let (conn_tx, conns) = mpsc::unbounded_channel();
        let st = Arc::clone(&state);
        tokio::spawn(async move {
            loop {
                let Ok((stream, _)) = listener.accept().await else {
                    return;
                };
                let st = Arc::clone(&st);
                let conn_tx = conn_tx.clone();
                tokio::spawn(async move {
                    let mut peek = [0u8; 256];
                    let n = stream.peek(&mut peek).await.unwrap_or(0);
                    let head = String::from_utf8_lossy(&peek[..n]).to_string();
                    if head.contains("/executor/connect") {
                        handle_ws(stream, st, conn_tx).await;
                    } else {
                        handle_http(stream, st).await;
                    }
                });
            }
        });
        Fake {
            url: format!("http://{addr}"),
            state,
            conns,
        }
    }

    /// Wait for the next authenticated executor connection.
    pub async fn accept(&mut self) -> Conn {
        tokio::time::timeout(WAIT, self.conns.recv())
            .await
            .expect("no executor connected")
            .expect("the fake server stopped")
    }
}

async fn handle_http(mut stream: TcpStream, state: Arc<Mutex<State>>) {
    let mut buf = Vec::new();
    let mut chunk = [0u8; 4096];
    let (head_end, len) = loop {
        let n = stream.read(&mut chunk).await.unwrap_or(0);
        if n == 0 {
            return;
        }
        buf.extend_from_slice(&chunk[..n]);
        if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            let head = String::from_utf8_lossy(&buf[..pos]).to_lowercase();
            let len = head
                .lines()
                .find_map(|l| l.strip_prefix("content-length:"))
                .and_then(|v| v.trim().parse::<usize>().ok())
                .unwrap_or(0);
            break (pos + 4, len);
        }
    };
    while buf.len() < head_end + len {
        let n = stream.read(&mut chunk).await.unwrap_or(0);
        if n == 0 {
            return;
        }
        buf.extend_from_slice(&chunk[..n]);
    }
    let request_line = String::from_utf8_lossy(&buf[..head_end])
        .lines()
        .next()
        .unwrap()
        .to_owned();
    assert!(
        request_line.starts_with("POST /api/v1/executors/enroll "),
        "{request_line}"
    );
    let body: EnrollExecutorRequest =
        serde_json::from_slice(&buf[head_end..head_end + len]).unwrap();
    let (status, text) = if body.token != TOKEN {
        ("403 Forbidden", "bad token".to_owned())
    } else {
        let key_bytes: [u8; 32] = STANDARD
            .decode(&body.public_key)
            .unwrap()
            .try_into()
            .unwrap();
        let key = VerifyingKey::from_bytes(&key_bytes).unwrap();
        let id = ExecutorId::new();
        let name = body.name.clone().unwrap_or_else(|| "test-runner".into());
        state.lock().unwrap().enrolled = Some((id, key, body));
        (
            "200 OK",
            serde_json::to_string(&EnrollExecutorResponse {
                executor_id: id,
                name,
            })
            .unwrap(),
        )
    };
    let response = format!(
        "HTTP/1.1 {status}\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{text}",
        text.len()
    );
    let _ = stream.write_all(response.as_bytes()).await;
    let _ = stream.shutdown().await;
}

async fn handle_ws(
    stream: TcpStream,
    state: Arc<Mutex<State>>,
    conn_tx: mpsc::UnboundedSender<Conn>,
) {
    let Ok(ws) = tokio_tungstenite::accept_async(stream).await else {
        return;
    };
    let (mut sink, mut stream) = ws.split();
    let nonce = [7u8; 32];
    let challenge = ServerToExecutor::Challenge {
        nonce: STANDARD.encode(nonce),
    };
    sink.send(Message::text(serde_json::to_string(&challenge).unwrap()))
        .await
        .unwrap();
    let Some(Ok(Message::Text(text))) = stream.next().await else {
        return;
    };
    let ExecutorToServer::Hello {
        executor_id,
        signature,
        protocol,
        version,
        capabilities,
    } = serde_json::from_str(text.as_str()).unwrap()
    else {
        return;
    };
    assert_eq!(
        protocol,
        perry_protocol::executor::EXECUTOR_PROTOCOL_VERSION
    );
    let (id, key, _) = state
        .lock()
        .unwrap()
        .enrolled
        .clone()
        .expect("not enrolled");
    let sig_bytes: [u8; 64] = STANDARD.decode(signature).unwrap().try_into().unwrap();
    let ok = executor_id == id
        && key
            .verify(
                &signing_payload(&nonce, &id),
                &Signature::from_bytes(&sig_bytes),
            )
            .is_ok();
    if !ok {
        state.lock().unwrap().rejected += 1;
        let _ = sink.close().await;
        return;
    }
    let ack = ServerToExecutor::HelloAck {
        executor_id: id,
        name: "test-runner".into(),
        protocol: Some(EXECUTOR_PROTOCOL_VERSION),
    };
    sink.send(Message::text(serde_json::to_string(&ack).unwrap()))
        .await
        .unwrap();

    let (to_exec, mut to_exec_rx) = mpsc::unbounded_channel::<Message>();
    let (from_exec_tx, from_exec) = mpsc::unbounded_channel();
    tokio::spawn(async move {
        while let Some(msg) = to_exec_rx.recv().await {
            let close = matches!(msg, Message::Close(_));
            if sink.send(msg).await.is_err() || close {
                break;
            }
        }
        let _ = sink.close().await;
    });
    tokio::spawn(async move {
        while let Some(Ok(msg)) = stream.next().await {
            if let Message::Text(t) = msg
                && let Ok(m) = serde_json::from_str::<ExecutorToServer>(t.as_str())
                && from_exec_tx.send(m).is_err()
            {
                break;
            }
        }
    });
    let _ = conn_tx.send(Conn {
        hello_caps: capabilities,
        hello_version: version,
        tx: to_exec,
        rx: from_exec,
        next_id: 100,
    });
}

/// The shell for tests: no login shell, so no user profile changes the output.
pub fn test_shell() -> ShellSpec {
    ShellSpec {
        program: "/bin/sh".into(),
        args: vec!["-c".into()],
        env: Default::default(),
    }
}

/// An enrolled executor that runs against a fake server.
pub struct Setup {
    pub fake: Fake,
    pub conn: Conn,
    pub config_dir: tempfile::TempDir,
    pub config: Config,
    pub root: PathBuf,
    pub ws: WorkspaceId,
    pub session: SessionId,
    pub home: Home,
    task: tokio::task::JoinHandle<()>,
}

impl Drop for Setup {
    fn drop(&mut self) {
        self.task.abort();
    }
}

pub async fn setup() -> Setup {
    let mut fake = Fake::start().await;
    let config_dir = tempfile::tempdir().unwrap();
    let config = enroll(
        config_dir.path(),
        &EnrollOptions {
            url: fake.url.clone(),
            token: TOKEN.into(),
            name: Some("test-runner".into()),
            root: Some(config_dir.path().join("root")),
            tls: TlsOptions::default(),
            shell: None,
        },
    )
    .await
    .unwrap();
    let key = perry_executor::config::load_key(config_dir.path()).unwrap();
    let rt = Runtime::with_shell(config.clone(), key, TlsOptions::default(), test_shell());
    let task = tokio::spawn(async move { rt.run_forever().await });
    let conn = fake.accept().await;
    Setup {
        root: config.root.clone(),
        fake,
        conn,
        config_dir,
        config,
        ws: WorkspaceId::new(),
        session: SessionId::new(),
        home: Home::new(),
        task,
    }
}

/// Like [`setup`], but the executor is the real program `exe` in its own process (`run`). It
/// uses the config of the setup. The caller kills the child.
pub async fn setup_process(exe: &Path) -> (Setup, std::process::Child) {
    let mut fake = Fake::start().await;
    let config_dir = tempfile::tempdir().unwrap();
    let config = enroll(
        config_dir.path(),
        &EnrollOptions {
            url: fake.url.clone(),
            token: TOKEN.into(),
            name: Some("test-runner".into()),
            root: Some(config_dir.path().join("root")),
            tls: TlsOptions::default(),
            shell: None,
        },
    )
    .await
    .unwrap();
    let child = Command::new(exe)
        .arg("run")
        .env("PERRY_EXECUTOR_HOME", config_dir.path())
        .env("RUST_LOG", "info")
        .stdin(std::process::Stdio::null())
        .spawn()
        .unwrap();
    let conn = fake.accept().await;
    let setup = Setup {
        root: config.root.clone(),
        fake,
        conn,
        config_dir,
        config,
        ws: WorkspaceId::new(),
        session: SessionId::new(),
        home: Home::new(),
        task: tokio::spawn(async {}),
    };
    (setup, child)
}

impl Setup {
    pub fn checkout(&self) -> PathBuf {
        self.root
            .join("checkouts")
            .join(self.ws.to_string())
            .join(self.session.to_string())
    }

    /// Send an exec: `exec_start` and the chunks of the bundle.
    pub fn send_exec(&mut self, spec: Exec) -> RequestId {
        let id = self.conn.id();
        let chunks: Vec<&[u8]> = split_chunks(&spec.bundle).collect();
        self.conn.send(&ServerToExecutor::ExecStart {
            id,
            workspace_id: self.ws,
            session_id: self.session,
            bundle_chunks: chunks.len() as u32,
            snapshot: spec.snapshot,
            forced_files: spec.forced,
            command: spec.command,
            timeout_s: spec.timeout_s,
            sync_back: spec.sync_back,
            env: spec.env,
        });
        for (index, chunk) in chunks.into_iter().enumerate() {
            self.conn.send(&ServerToExecutor::BundleChunk {
                id,
                index: index as u32,
                data: STANDARD.encode(chunk),
            });
        }
        id
    }

    /// Read messages until the exec is complete.
    pub async fn finish_exec(&mut self, id: RequestId) -> ExecResult {
        let mut out = Vec::new();
        let mut exit = None;
        let mut result = Vec::new();
        let mut want_chunks = 0u32;
        let mut got_chunks = 0u32;
        loop {
            if let Some(ExecutorToServer::ExecExit { .. }) = &exit
                && got_chunks == want_chunks
            {
                break;
            }
            match self.conn.recv().await {
                ExecutorToServer::ExecOutput { id: i, seq, data } if i == id => {
                    assert_eq!(seq, out.len() as u64, "seq is the byte offset");
                    out.extend(STANDARD.decode(data).unwrap());
                }
                m @ ExecutorToServer::ExecExit { id: i, .. } if i == id => {
                    if let ExecutorToServer::ExecExit {
                        result_bundle_chunks,
                        ..
                    } = &m
                    {
                        want_chunks = result_bundle_chunks.unwrap_or(0);
                    }
                    exit = Some(m);
                }
                ExecutorToServer::ResultChunk { id: i, index, data } if i == id => {
                    assert_eq!(index, got_chunks);
                    got_chunks += 1;
                    result.extend(STANDARD.decode(data).unwrap());
                }
                other => panic!("unexpected message: {other:?}"),
            }
        }
        let Some(ExecutorToServer::ExecExit {
            code,
            snapshot_applied,
            result_commit,
            error,
            duration_ms,
            ..
        }) = exit
        else {
            unreachable!()
        };
        ExecResult {
            output: String::from_utf8_lossy(&out).into_owned(),
            code,
            snapshot_applied,
            result_commit,
            result_bundle: result,
            error,
            duration_ms,
        }
    }

    pub async fn exec(&mut self, spec: Exec) -> ExecResult {
        let id = self.send_exec(spec);
        self.finish_exec(id).await
    }
}

pub struct Exec {
    pub bundle: Vec<u8>,
    pub snapshot: String,
    pub forced: Vec<ForcedFile>,
    pub command: Option<String>,
    pub timeout_s: u32,
    pub sync_back: bool,
    /// The environment settings of the server.
    pub env: std::collections::BTreeMap<String, String>,
}

impl Exec {
    pub fn new(snapshot: &Snapshot, command: &str) -> Self {
        Self {
            bundle: snapshot.bundle.clone(),
            snapshot: snapshot.sha.clone(),
            forced: Vec::new(),
            command: Some(command.to_owned()),
            timeout_s: 60,
            sync_back: false,
            env: Default::default(),
        }
    }

    /// Add one environment setting of the server.
    pub fn with_env(mut self, name: &str, value: &str) -> Self {
        self.env.insert(name.to_owned(), value.to_owned());
        self
    }
}

#[derive(Debug)]
pub struct ExecResult {
    pub output: String,
    pub code: Option<i32>,
    pub snapshot_applied: bool,
    pub result_commit: Option<String>,
    pub result_bundle: Vec<u8>,
    pub error: Option<String>,
    pub duration_ms: u64,
}

pub fn forced(path: &str, data: &str) -> ForcedFile {
    ForcedFile {
        path: path.into(),
        data_base64: STANDARD.encode(data),
    }
}

/// A snapshot of the home repository, with a bundle.
#[derive(Clone)]
pub struct Snapshot {
    pub sha: String,
    pub bundle: Vec<u8>,
}

/// A fake home runner: a work tree with a git repository.
pub struct Home {
    pub dir: tempfile::TempDir,
    n: u32,
}

pub fn git_in(dir: &Path, args: &[&str], envs: &[(&str, &str)]) -> String {
    let mut cmd = Command::new("git");
    cmd.current_dir(dir)
        .args(args)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_AUTHOR_NAME", "t")
        .env("GIT_AUTHOR_EMAIL", "t@example.invalid")
        .env("GIT_COMMITTER_NAME", "t")
        .env("GIT_COMMITTER_EMAIL", "t@example.invalid");
    for (k, v) in envs {
        cmd.env(k, v);
    }
    let out = cmd.output().unwrap();
    assert!(
        out.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).trim().to_owned()
}

impl Home {
    pub fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        git_in(dir.path(), &["init", "-q"], &[]);
        Self { dir, n: 0 }
    }

    pub fn path(&self) -> &Path {
        self.dir.path()
    }

    pub fn write(&self, rel: &str, content: &str) {
        let path = self.path().join(rel);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, content).unwrap();
    }

    pub fn remove(&self, rel: &str) {
        std::fs::remove_file(self.path().join(rel)).unwrap();
    }

    /// Make a snapshot commit of the work tree (design-v6 5.2) and a bundle of it. `base` is
    /// the last snapshot that the executor acknowledged.
    pub fn snapshot(&mut self, base: Option<&Snapshot>) -> Snapshot {
        self.n += 1;
        let index = self.path().join(".git").join("snap-index");
        let _ = std::fs::remove_file(&index);
        let envs = [("GIT_INDEX_FILE", index.to_str().unwrap())];
        git_in(self.path(), &["add", "-A"], &envs);
        let tree = git_in(self.path(), &["write-tree"], &envs);
        let head = Command::new("git")
            .current_dir(self.path())
            .args(["rev-parse", "--verify", "-q", "HEAD"])
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .output()
            .unwrap();
        let mut args = vec![
            "commit-tree".to_owned(),
            tree,
            "-m".into(),
            "snapshot".into(),
        ];
        if head.status.success() {
            args.push("-p".into());
            args.push(String::from_utf8_lossy(&head.stdout).trim().to_owned());
        }
        let args: Vec<&str> = args.iter().map(String::as_str).collect();
        let sha = git_in(self.path(), &args, &[]);
        let refname = format!("refs/perry/snapshots/s/{}", self.n);
        git_in(self.path(), &["update-ref", &refname, &sha], &[]);
        let file = self.path().join(".git").join("snap.bundle");
        let mut bundle_args = vec![
            "bundle".to_owned(),
            "create".into(),
            "-q".into(),
            file.to_string_lossy().into_owned(),
            refname,
        ];
        if let Some(base) = base {
            bundle_args.push(format!("^{}", base.sha));
        }
        let bundle_args: Vec<&str> = bundle_args.iter().map(String::as_str).collect();
        git_in(self.path(), &bundle_args, &[]);
        let bundle = std::fs::read(&file).unwrap();
        Snapshot { sha, bundle }
    }

    /// Commit the work tree, so that later snapshots have a parent.
    pub fn commit_all(&self) {
        git_in(self.path(), &["add", "-A"], &[]);
        git_in(self.path(), &["commit", "-q", "-m", "c"], &[]);
    }
}
