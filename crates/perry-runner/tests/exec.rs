//! Tests of remote commands on the home runner: `list_runners`, `run_on` and the terminal
//! sync. The daemon runs in-process. The test is the server: it speaks the runner protocol on
//! a real WebSocket. It is also the pi extension: it calls the loopback API with the token of
//! a session. Executors do not exist: the test plays the answers of the server.
//! Git tests use their own identity.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use base64::Engine as _;
use futures_util::{SinkExt, StreamExt};
use perry_protocol::executor::{ExecutorInfo, ExecutorStatus, ForcedFile};
use perry_protocol::runner::{RunnerRequest, RunnerResponse, RunnerToServer, ServerToRunner};
use perry_protocol::{ExecutorId, RequestId, SessionId};
use perry_runner::{Daemon, DaemonConfig};
use serde_json::{Value, json};
use tempfile::TempDir;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::sync::mpsc;
use tokio_tungstenite::tungstenite::Message;

const TOKEN: &str = "exec-test-token";

fn git(dir: &Path, args: &[&str]) -> String {
    let out = Command::new("git")
        .args(args)
        .current_dir(dir)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_SYSTEM", "/dev/null")
        .env("GIT_AUTHOR_NAME", "Test")
        .env("GIT_AUTHOR_EMAIL", "test@example.com")
        .env("GIT_COMMITTER_NAME", "Test")
        .env("GIT_COMMITTER_EMAIL", "test@example.com")
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).trim().to_owned()
}

fn write(dir: &Path, name: &str, text: &str) {
    let path = dir.join(name);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, text).unwrap();
}

fn b64(data: &[u8]) -> String {
    base64::engine::general_purpose::STANDARD.encode(data)
}

fn executor(name: &str, os: &str) -> ExecutorInfo {
    ExecutorInfo {
        id: ExecutorId::new(),
        name: name.into(),
        labels: [("os".to_owned(), os.to_owned())].into(),
        user_labels: Default::default(),
        workspaces: None,
        status: ExecutorStatus::Online,
        capabilities: None,
        created_at: "2026-11-30T10:00:00Z".into(),
        last_seen_at: None,
        last_address: None,
        version: None,
        revoked_at: None,
    }
}

/// The server side of the runner WebSocket.
struct Server {
    to_runner: mpsc::UnboundedSender<ServerToRunner>,
    from_runner: mpsc::UnboundedReceiver<RunnerToServer>,
}

impl Server {
    async fn connect(addr: std::net::SocketAddr) -> Self {
        let (ws, _) = tokio_tungstenite::connect_async(format!("ws://{addr}"))
            .await
            .unwrap();
        let (mut sink, mut stream) = ws.split();
        let hello = ServerToRunner::Hello {
            token: TOKEN.into(),
            protocol: perry_protocol::PROTOCOL_VERSION,
        };
        sink.send(Message::text(serde_json::to_string(&hello).unwrap()))
            .await
            .unwrap();
        let first = stream.next().await.unwrap().unwrap();
        assert!(first.to_text().unwrap().contains("hello_ack"));
        let (to_runner, mut out_rx) = mpsc::unbounded_channel::<ServerToRunner>();
        let (in_tx, from_runner) = mpsc::unbounded_channel();
        tokio::spawn(async move {
            while let Some(msg) = out_rx.recv().await {
                if sink
                    .send(Message::text(serde_json::to_string(&msg).unwrap()))
                    .await
                    .is_err()
                {
                    break;
                }
            }
            let _ = sink.close().await;
        });
        tokio::spawn(async move {
            while let Some(Ok(frame)) = stream.next().await {
                if let Message::Text(text) = frame
                    && let Ok(msg) = serde_json::from_str::<RunnerToServer>(text.as_str())
                {
                    let _ = in_tx.send(msg);
                }
            }
        });
        Self {
            to_runner,
            from_runner,
        }
    }

    fn send(&self, msg: ServerToRunner) {
        self.to_runner.send(msg).unwrap();
    }

    async fn next(&mut self) -> RunnerToServer {
        tokio::time::timeout(Duration::from_secs(20), self.from_runner.recv())
            .await
            .expect("the runner sends a message")
            .expect("the connection stays open")
    }

    /// The next runner request.
    async fn request(&mut self) -> (String, RunnerRequest) {
        match self.next().await {
            RunnerToServer::Request { rid, body } => (rid, body),
            other => panic!("expected a request, got {other:?}"),
        }
    }

    fn respond(&self, rid: &str, result: RunnerResponse) {
        self.send(ServerToRunner::Response {
            rid: rid.to_owned(),
            result,
        });
    }

    /// Answer `resolve_executor` with this executor.
    async fn resolve(&mut self, executor: &ExecutorInfo) -> String {
        let (rid, body) = self.request().await;
        let RunnerRequest::ResolveExecutor { target, .. } = body else {
            panic!("expected resolve_executor, got {body:?}");
        };
        self.respond(
            &rid,
            RunnerResponse::Executor {
                executor: executor.clone(),
            },
        );
        target
    }

    /// Read an `exec_start` and its bundle chunks, and accept it.
    async fn start(&mut self, executor: &ExecutorInfo) -> Started {
        let (rid, body) = self.request().await;
        let RunnerRequest::ExecStart {
            exec_id,
            target,
            snapshot,
            base,
            bundle_chunks,
            forced_files,
            command,
            timeout_s,
            sync_back,
            ..
        } = body
        else {
            panic!("expected exec_start, got {body:?}");
        };
        let mut bundle = Vec::new();
        for index in 0..bundle_chunks {
            let RunnerToServer::ExecBundleChunk {
                exec_id: id,
                index: i,
                data,
            } = self.next().await
            else {
                panic!("expected a bundle chunk");
            };
            assert_eq!((id.as_str(), i), (exec_id.as_str(), index));
            bundle.extend(
                base64::engine::general_purpose::STANDARD
                    .decode(data)
                    .unwrap(),
            );
        }
        self.respond(
            &rid,
            RunnerResponse::ExecAccepted {
                executor: executor.clone(),
            },
        );
        Started {
            exec_id,
            target,
            snapshot,
            base,
            bundle,
            forced_files,
            command,
            timeout_s,
            sync_back,
        }
    }

    fn output(&self, exec_id: &str, seq: u64, text: &str) {
        self.send(ServerToRunner::ExecOutput {
            exec_id: exec_id.to_owned(),
            seq,
            data: b64(text.as_bytes()),
        });
    }

    fn exit(&self, exec_id: &str, code: Option<i32>, applied: bool, error: Option<&str>) {
        self.send(ServerToRunner::ExecExit {
            exec_id: exec_id.to_owned(),
            code,
            duration_ms: 12,
            snapshot_applied: applied,
            result_commit: None,
            result_chunks: None,
            error: error.map(str::to_owned),
        });
    }
}

#[derive(Debug)]
struct Started {
    exec_id: String,
    target: String,
    snapshot: String,
    base: Option<String>,
    bundle: Vec<u8>,
    forced_files: Vec<ForcedFile>,
    command: Option<String>,
    timeout_s: u32,
    sync_back: bool,
}

struct Fixture {
    ws: TempDir,
    repo: TempDir,
    daemon: Daemon,
    server: Server,
    session: SessionId,
    url: String,
    token: String,
    addr: std::net::SocketAddr,
}

impl Fixture {
    async fn new() -> Self {
        let repo = TempDir::new().unwrap();
        let p = repo.path();
        git(p, &["init", "-q", "-b", "main"]);
        write(p, ".gitignore", ".env\ntarget/\n");
        write(p, "a.txt", "one\n");
        write(p, "b.txt", "two\n");
        git(p, &["add", "."]);
        git(p, &["commit", "-q", "-m", "first"]);
        Self::with(TempDir::new().unwrap(), repo, SessionId::new()).await
    }

    async fn with(ws: TempDir, repo: TempDir, session: SessionId) -> Self {
        let mut config = DaemonConfig::new(TOKEN, ws.path());
        config.ssh_root = ws.path().join("ssh");
        config.delegates.poll_wait = Duration::from_millis(300);
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let daemon = Daemon::new(config);
        let d = daemon.clone();
        tokio::spawn(async move {
            let _ = d.serve(listener).await;
        });
        let server = Server::connect(addr).await;
        daemon.delegates().execs().set_cwd(session, repo.path());
        let token = daemon.delegates().issue_token(session, 0);
        let url = daemon.delegates().url().unwrap().to_owned();
        Self {
            ws,
            repo,
            daemon,
            server,
            session,
            url,
            token,
            addr,
        }
    }

    /// Call the loopback API as the extension.
    async fn http(&self, method: &str, path: &str, body: Option<Value>) -> (u16, Value) {
        http(&self.url, method, path, Some(&self.token), body).await
    }

    /// Start a command and return its id.
    async fn run(&self, body: Value) -> String {
        let (status, answer) = self.http("POST", "/exec", Some(body)).await;
        assert_eq!(status, 200, "{answer}");
        answer["exec_id"].as_str().unwrap().to_owned()
    }

    /// Wait for the final result of a call.
    async fn result(&self, id: &str) -> Value {
        for _ in 0..100 {
            let (status, body) = self.http("GET", &format!("/exec/{id}/result"), None).await;
            assert_eq!(status, 200, "{body}");
            if body["status"] != "running" {
                return body;
            }
        }
        panic!("the call did not end");
    }

    fn state_file(&self) -> PathBuf {
        self.ws
            .path()
            .join(".perry/exec")
            .join(format!("{}.json", self.session))
    }
}

async fn http(
    base: &str,
    method: &str,
    path: &str,
    token: Option<&str>,
    body: Option<Value>,
) -> (u16, Value) {
    let addr = base.trim_start_matches("http://");
    let mut stream = tokio::net::TcpStream::connect(addr).await.unwrap();
    let body = body.map(|b| b.to_string()).unwrap_or_default();
    let mut head = format!("{method} {path} HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\n");
    if let Some(token) = token {
        head.push_str(&format!("Authorization: Bearer {token}\r\n"));
    }
    head.push_str(&format!(
        "Content-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
        body.len()
    ));
    stream.write_all(head.as_bytes()).await.unwrap();
    let mut raw = Vec::new();
    tokio::time::timeout(Duration::from_secs(20), stream.read_to_end(&mut raw))
        .await
        .expect("the runner answers")
        .unwrap();
    let text = String::from_utf8(raw).unwrap();
    let (head, body) = text.split_once("\r\n\r\n").unwrap();
    let status = head.split(' ').nth(1).unwrap().parse().unwrap();
    (status, serde_json::from_str(body).unwrap_or(Value::Null))
}

fn unbundle_has(bundle: &[u8], commit: &str) -> bool {
    let dir = TempDir::new().unwrap();
    let side = TempDir::new().unwrap();
    git(dir.path(), &["init", "-q"]);
    let file = side.path().join("b.bundle");
    std::fs::write(&file, bundle).unwrap();
    git(dir.path(), &["bundle", "unbundle", file.to_str().unwrap()]);
    Command::new("git")
        .args(["cat-file", "-e", &format!("{commit}^{{commit}}")])
        .current_dir(dir.path())
        .status()
        .unwrap()
        .success()
}

#[tokio::test]
async fn list_runners_asks_the_server_with_the_session() {
    let mut fx = Fixture::new().await;
    let mac = executor("mac", "macos");
    let url = fx.url.clone();
    let token = fx.token.clone();
    let call = tokio::spawn(async move { http(&url, "GET", "/runners", Some(&token), None).await });
    let (rid, body) = fx.server.request().await;
    assert_eq!(
        body,
        RunnerRequest::ListExecutors {
            session_id: fx.session
        }
    );
    fx.server.respond(
        &rid,
        RunnerResponse::Executors {
            executors: vec![mac.clone()],
        },
    );
    let (status, answer) = call.await.unwrap();
    assert_eq!(status, 200);
    assert_eq!(answer["runners"][0]["name"], "mac");
    assert_eq!(answer["runners"][0]["status"], "online");
    assert_eq!(answer["runners"][0]["labels"]["os"], "macos");
    // A call without a token does not work.
    let (status, _) = http(&fx.url, "GET", "/runners", None, None).await;
    assert_eq!(status, 401);
}

#[tokio::test]
async fn run_on_resolves_first_pins_the_id_and_sends_incremental_bundles() {
    let mut fx = Fixture::new().await;
    let p = fx.repo.path().to_owned();
    write(&p, "new.txt", "untracked\n");
    write(&p, ".env", "SECRET=1\n");
    let mac = executor("mac", "macos");

    let id = fx
        .run(json!({
            "target": "os=macos", "command": "echo hi", "timeout_s": 30,
            "include": [".env"],
        }))
        .await;
    assert_eq!(fx.server.resolve(&mac).await, "os=macos");
    let first = fx.server.start(&mac).await;
    assert_eq!(first.target, format!("id:{}", mac.id));
    assert_eq!(first.command.as_deref(), Some("echo hi"));
    assert_eq!(first.timeout_s, 30);
    assert!(!first.sync_back);
    assert_eq!(first.base, None, "the first bundle has no base");
    assert!(unbundle_has(&first.bundle, &first.snapshot));
    // The snapshot has the untracked file, not the ignored one. The ignored one is forced.
    let files = git(&p, &["ls-tree", "-r", "--name-only", &first.snapshot]);
    assert!(
        files.contains("new.txt") && !files.contains(".env"),
        "{files}"
    );
    assert_eq!(first.forced_files.len(), 1);
    assert_eq!(first.forced_files[0].path, ".env");
    // The snapshot is kept under a ref. The branch is not changed.
    let refs = git(&p, &["for-each-ref", "refs/perry/snapshots/"]);
    assert!(refs.contains(&first.snapshot), "{refs}");
    assert_eq!(git(&p, &["rev-parse", "--abbrev-ref", "HEAD"]), "main");

    fx.server.output(&first.exec_id, 0, "hel");
    fx.server.output(&first.exec_id, 3, "lo\n");
    fx.server.exit(&first.exec_id, Some(3), true, None);
    let result = fx.result(&id).await;
    assert_eq!(result["status"], "done", "{result}");
    assert_eq!(result["target"], "mac");
    assert_eq!(result["exit_code"], 3);
    assert_eq!(result["output"], "hello\n");
    assert_eq!(result["duration_ms"], 12);

    // The acknowledged snapshot is in the state file, and the next bundle is incremental.
    let state: Value =
        serde_json::from_str(&std::fs::read_to_string(fx.state_file()).unwrap()).unwrap();
    assert_eq!(state["acked"][mac.id.to_string()], first.snapshot);
    write(&p, "a.txt", "changed\n");
    let id = fx
        .run(json!({"target": "mac", "command": "cat a.txt"}))
        .await;
    assert_eq!(fx.server.resolve(&mac).await, "mac");
    let second = fx.server.start(&mac).await;
    assert_eq!(second.base.as_deref(), Some(first.snapshot.as_str()));
    assert_ne!(second.snapshot, first.snapshot);
    assert!(second.bundle.len() < first.bundle.len());
    assert_eq!(second.timeout_s, 600, "the default timeout");
    fx.server.exit(&second.exec_id, Some(0), true, None);
    assert_eq!(fx.result(&id).await["exit_code"], 0);

    // Nothing changed: the snapshot is the same and the bundle is empty.
    let id = fx.run(json!({"target": "mac", "command": "true"})).await;
    fx.server.resolve(&mac).await;
    let third = fx.server.start(&mac).await;
    assert_eq!(third.snapshot, second.snapshot);
    assert!(third.bundle.is_empty());
    fx.server.exit(&third.exec_id, Some(0), true, None);
    fx.result(&id).await;
}

#[tokio::test]
async fn the_acknowledged_snapshot_survives_a_restart_of_the_runner() {
    let mut fx = Fixture::new().await;
    let mac = executor("mac", "macos");
    let id = fx.run(json!({"target": "mac", "command": "true"})).await;
    fx.server.resolve(&mac).await;
    let first = fx.server.start(&mac).await;
    fx.server.exit(&first.exec_id, Some(0), true, None);
    fx.result(&id).await;

    let Fixture {
        ws, repo, session, ..
    } = fx;
    write(repo.path(), "a.txt", "after the restart\n");
    let mut fx = Fixture::with(ws, repo, session).await;
    let id = fx.run(json!({"target": "mac", "command": "true"})).await;
    fx.server.resolve(&mac).await;
    let second = fx.server.start(&mac).await;
    assert_eq!(second.base.as_deref(), Some(first.snapshot.as_str()));
    fx.server.exit(&second.exec_id, Some(0), true, None);
    fx.result(&id).await;
}

#[tokio::test]
async fn an_executor_that_lost_its_checkout_gets_the_whole_history() {
    let mut fx = Fixture::new().await;
    let mac = executor("mac", "macos");
    let id = fx.run(json!({"target": "mac", "command": "true"})).await;
    fx.server.resolve(&mac).await;
    let first = fx.server.start(&mac).await;
    fx.server.exit(&first.exec_id, Some(0), true, None);
    fx.result(&id).await;

    write(fx.repo.path(), "a.txt", "changed\n");
    let id = fx.run(json!({"target": "mac", "command": "true"})).await;
    fx.server.resolve(&mac).await;
    let second = fx.server.start(&mac).await;
    assert!(second.base.is_some());
    // The executor cannot apply the bundle: a prerequisite is missing.
    fx.server.exit(
        &second.exec_id,
        None,
        false,
        Some("missing prerequisite commit"),
    );
    let third = fx.server.start(&mac).await;
    assert_eq!(third.base, None);
    assert_eq!(third.snapshot, second.snapshot);
    assert!(unbundle_has(&third.bundle, &third.snapshot));
    fx.server.exit(&third.exec_id, Some(0), true, None);
    let result = fx.result(&id).await;
    assert_eq!(result["status"], "done", "{result}");
}

#[tokio::test]
async fn an_abort_sends_exec_cancel_and_the_call_ends_as_cancelled() {
    let mut fx = Fixture::new().await;
    let mac = executor("mac", "macos");
    let id = fx
        .run(json!({"target": "mac", "command": "sleep 100"}))
        .await;
    fx.server.resolve(&mac).await;
    let started = fx.server.start(&mac).await;
    let (status, _) = fx
        .http("POST", &format!("/exec/{id}/abort"), Some(json!({})))
        .await;
    assert_eq!(status, 200);
    let RunnerToServer::ExecCancel { exec_id } = fx.server.next().await else {
        panic!("expected exec_cancel");
    };
    assert_eq!(exec_id, started.exec_id);
    fx.server.output(&started.exec_id, 0, "partial");
    fx.server
        .exit(&started.exec_id, None, true, Some("cancelled"));
    let result = fx.result(&id).await;
    assert_eq!(result["status"], "cancelled", "{result}");
    assert_eq!(result["output"], "partial");
    // The call of another session cannot be aborted or read.
    let other = fx.daemon.delegates().issue_token(SessionId::new(), 0);
    let (status, _) = http(
        &fx.url,
        "GET",
        &format!("/exec/{id}/result"),
        Some(&other),
        None,
    )
    .await;
    assert_eq!(status, 404);
}

#[tokio::test]
async fn calls_to_different_targets_run_at_the_same_time() {
    let mut fx = Fixture::new().await;
    let mac = executor("mac", "macos");
    let linux = executor("box", "linux");
    let a = fx.run(json!({"target": "mac", "command": "uname"})).await;
    let b = fx.run(json!({"target": "box", "command": "uname"})).await;
    // Both calls are in flight. Answer all requests in any order.
    let mut started = Vec::new();
    while started.len() < 2 {
        let (rid, body) = fx.server.request().await;
        match body {
            RunnerRequest::ResolveExecutor { target, .. } => {
                let e = if target == "mac" { &mac } else { &linux };
                fx.server.respond(
                    &rid,
                    RunnerResponse::Executor {
                        executor: e.clone(),
                    },
                );
            }
            RunnerRequest::ExecStart {
                exec_id,
                target,
                bundle_chunks,
                ..
            } => {
                for _ in 0..bundle_chunks {
                    fx.server.next().await;
                }
                let e = if target.ends_with(&mac.id.to_string()) {
                    &mac
                } else {
                    &linux
                };
                fx.server.respond(
                    &rid,
                    RunnerResponse::ExecAccepted {
                        executor: e.clone(),
                    },
                );
                started.push((exec_id, e.name.clone()));
            }
            other => panic!("unexpected {other:?}"),
        }
    }
    // The second call finishes first.
    for (exec_id, name) in started.iter().rev() {
        fx.server.output(exec_id, 0, &format!("{name} output"));
        fx.server.exit(exec_id, Some(0), true, None);
    }
    let (ra, rb) = (fx.result(&a).await, fx.result(&b).await);
    assert_eq!(
        (ra["target"].as_str(), ra["output"].as_str()),
        (Some("mac"), Some("mac output"))
    );
    assert_eq!(
        (rb["target"].as_str(), rb["output"].as_str()),
        (Some("box"), Some("box output"))
    );
}

#[tokio::test]
async fn server_errors_and_a_lost_connection_fail_the_call() {
    let mut fx = Fixture::new().await;
    let id = fx.run(json!({"target": "nope", "command": "true"})).await;
    let (rid, _) = fx.server.request().await;
    fx.server.respond(
        &rid,
        RunnerResponse::Error {
            code: "no_match".into(),
            message: "no runner has the name nope".into(),
        },
    );
    let result = fx.result(&id).await;
    assert_eq!(result["status"], "failed");
    assert_eq!(result["code"], "no_match");
    assert!(result["message"].as_str().unwrap().contains("nope"));

    // `exec_failed` from the server.
    let mac = executor("mac", "macos");
    let id = fx.run(json!({"target": "mac", "command": "true"})).await;
    fx.server.resolve(&mac).await;
    let started = fx.server.start(&mac).await;
    fx.server.send(ServerToRunner::ExecFailed {
        exec_id: started.exec_id,
        code: "executor_lost".into(),
        message: "the runner went away".into(),
    });
    let result = fx.result(&id).await;
    assert_eq!(result["code"], "executor_lost", "{result}");

    // The connection ends in the middle of a command.
    let id = fx.run(json!({"target": "mac", "command": "true"})).await;
    fx.server.resolve(&mac).await;
    let _ = fx.server.start(&mac).await;
    let Fixture { server, .. } = &mut fx;
    drop(std::mem::replace(
        server,
        // A closed channel replaces the server: the writer task ends and closes the socket.
        {
            let (to_runner, _) = mpsc::unbounded_channel();
            let (_, from_runner) = mpsc::unbounded_channel();
            Server {
                to_runner,
                from_runner,
            }
        },
    ));
    let result = fx.result(&id).await;
    assert_eq!(result["code"], "disconnected", "{result}");
    // A bad request is a 400.
    let (status, _) = fx
        .http("POST", "/exec", Some(json!({"target": "x", "command": ""})))
        .await;
    assert_eq!(status, 400);
    let (status, _) = fx
        .http(
            "POST",
            "/exec",
            Some(json!({"target": "x", "command": "y", "timeout_s": 99999})),
        )
        .await;
    assert_eq!(status, 400);
}

/// The executor side of a result: the snapshot bundle in a clone, a change and a commit.
fn result_bundle(started: &Started, change: impl FnOnce(&Path)) -> (String, Vec<u8>) {
    let exec = TempDir::new().unwrap();
    let side = TempDir::new().unwrap();
    let e = exec.path();
    git(e, &["init", "-q"]);
    let file = side.path().join("in.bundle");
    std::fs::write(&file, &started.bundle).unwrap();
    git(e, &["bundle", "unbundle", file.to_str().unwrap()]);
    git(e, &["checkout", "-q", "--detach", &started.snapshot]);
    change(e);
    git(e, &["add", "-A"]);
    git(e, &["commit", "-q", "-m", "result"]);
    let commit = git(e, &["rev-parse", "HEAD"]);
    git(e, &["update-ref", "refs/heads/result", &commit]);
    let out = Command::new("git")
        .args([
            "bundle",
            "create",
            "-",
            "refs/heads/result",
            "--not",
            &started.snapshot,
        ])
        .current_dir(e)
        .output()
        .unwrap();
    assert!(out.status.success());
    (commit, out.stdout)
}

fn send_result(fx: &Fixture, started: &Started, commit: &str, bundle: &[u8]) {
    let chunks: Vec<&[u8]> = bundle.chunks(100).collect();
    fx.server.send(ServerToRunner::ExecExit {
        exec_id: started.exec_id.clone(),
        code: Some(0),
        duration_ms: 5,
        snapshot_applied: true,
        result_commit: Some(commit.to_owned()),
        result_chunks: Some(chunks.len() as u32),
        error: None,
    });
    for (index, part) in chunks.iter().enumerate() {
        fx.server.send(ServerToRunner::ExecResultChunk {
            exec_id: started.exec_id.clone(),
            index: index as u32,
            data: b64(part),
        });
    }
}

#[tokio::test]
async fn sync_back_merges_the_result_and_reports_conflicts() {
    let mut fx = Fixture::new().await;
    let p = fx.repo.path().to_owned();
    let mac = executor("mac", "macos");
    let id = fx
        .run(json!({"target": "mac", "command": "make", "sync_back": true}))
        .await;
    fx.server.resolve(&mac).await;
    let started = fx.server.start(&mac).await;
    assert!(started.sync_back);
    let (commit, bundle) = result_bundle(&started, |e| {
        write(e, "a.txt", "runner a\n");
        write(e, "b.txt", "runner b\n");
        write(e, "out/gen.txt", "generated\n");
    });
    // The agent edited a.txt while the command ran. b.txt is not changed locally.
    write(&p, "a.txt", "local a\n");
    send_result(&fx, &started, &commit, &bundle);
    let result = fx.result(&id).await;
    assert_eq!(result["status"], "done", "{result}");
    let sync = &result["sync_back"];
    let mut written: Vec<_> = sync["written"]
        .as_array()
        .unwrap()
        .iter()
        .map(|v| v.as_str().unwrap())
        .collect();
    written.sort();
    assert_eq!(written, ["b.txt", "out/gen.txt"]);
    assert_eq!(sync["conflicts"][0]["path"], "a.txt");
    assert!(
        sync["result_ref"]
            .as_str()
            .unwrap()
            .starts_with("refs/perry/results/")
    );
    assert_eq!(
        std::fs::read_to_string(p.join("a.txt")).unwrap(),
        "local a\n"
    );
    assert_eq!(
        std::fs::read_to_string(p.join("b.txt")).unwrap(),
        "runner b\n"
    );
    assert_eq!(
        std::fs::read_to_string(p.join("out/gen.txt")).unwrap(),
        "generated\n"
    );
    // The agent can read the runner version of the conflicting file with the ref.
    assert_eq!(
        git(
            &p,
            &[
                "show",
                &format!("{}:a.txt", sync["result_ref"].as_str().unwrap())
            ]
        ),
        "runner a"
    );

    // A result without conflicts, and a call that changed nothing.
    let id = fx
        .run(json!({"target": "mac", "command": "true", "sync_back": true}))
        .await;
    fx.server.resolve(&mac).await;
    let started = fx.server.start(&mac).await;
    fx.server.exit(&started.exec_id, Some(0), true, None);
    let result = fx.result(&id).await;
    assert_eq!(result["sync_back"]["written"], json!([]));
    assert!(
        result["sync_back"]["note"]
            .as_str()
            .unwrap()
            .contains("no tracked file")
    );
}

#[tokio::test]
async fn a_result_that_is_cut_off_is_not_merged() {
    let mut fx = Fixture::new().await;
    let mac = executor("mac", "macos");
    let id = fx
        .run(json!({"target": "mac", "command": "make", "sync_back": true}))
        .await;
    fx.server.resolve(&mac).await;
    let started = fx.server.start(&mac).await;
    let (commit, bundle) = result_bundle(&started, |e| write(e, "b.txt", "runner b\n"));
    fx.server.send(ServerToRunner::ExecExit {
        exec_id: started.exec_id.clone(),
        code: Some(0),
        duration_ms: 5,
        snapshot_applied: true,
        result_commit: Some(commit),
        result_chunks: Some(2),
        error: None,
    });
    fx.server.send(ServerToRunner::ExecResultChunk {
        exec_id: started.exec_id.clone(),
        index: 0,
        data: b64(&bundle[..10]),
    });
    fx.server.send(ServerToRunner::ExecFailed {
        exec_id: started.exec_id,
        code: "executor_lost".into(),
        message: "gone".into(),
    });
    let result = fx.result(&id).await;
    assert_eq!(result["status"], "done");
    assert!(
        result["sync_back"]["note"]
            .as_str()
            .unwrap()
            .contains("did not arrive")
    );
    assert_eq!(
        std::fs::read_to_string(fx.repo.path().join("b.txt")).unwrap(),
        "two\n"
    );
}

#[tokio::test]
async fn executor_sync_sends_a_sync_only_exec_and_answers_after_the_exit() {
    let mut fx = Fixture::new().await;
    let mac = executor("mac", "macos");
    fx.server.send(ServerToRunner::ExecutorSync {
        id: RequestId(7),
        session_id: fx.session,
        executor_id: mac.id,
    });
    // No `resolve_executor` is needed: the server names the executor.
    let started = fx.server.start(&mac).await;
    assert_eq!(started.target, format!("id:{}", mac.id));
    assert_eq!(started.command, None);
    assert!(started.forced_files.is_empty());
    assert!(unbundle_has(&started.bundle, &started.snapshot));
    fx.server.exit(&started.exec_id, None, true, None);
    let RunnerToServer::Ack { id } = fx.server.next().await else {
        panic!("expected ack");
    };
    assert_eq!(id, RequestId(7));

    // A failed sync is an error answer.
    fx.server.send(ServerToRunner::ExecutorSync {
        id: RequestId(8),
        session_id: fx.session,
        executor_id: mac.id,
    });
    let again = fx.server.start(&mac).await;
    assert_eq!(again.base.as_deref(), Some(started.snapshot.as_str()));
    fx.server
        .exit(&again.exec_id, None, false, Some("disk full"));
    // The runner retries once with the whole history.
    let full = fx.server.start(&mac).await;
    assert_eq!(full.base, None);
    fx.server
        .exit(&full.exec_id, None, false, Some("disk full"));
    let RunnerToServer::Error { id, message, .. } = fx.server.next().await else {
        panic!("expected error");
    };
    assert_eq!(id, Some(RequestId(8)));
    assert!(message.contains("disk full"), "{message}");

    // An unknown session cannot sync.
    fx.server.send(ServerToRunner::ExecutorSync {
        id: RequestId(9),
        session_id: SessionId::new(),
        executor_id: mac.id,
    });
    let RunnerToServer::Error { id, code, .. } = fx.server.next().await else {
        panic!("expected error");
    };
    assert_eq!((id, code.as_str()), (Some(RequestId(9)), "sync_failed"));
    let _ = fx.addr;
}

#[tokio::test]
async fn an_abort_before_the_start_sends_no_exec_start_and_no_cancel() {
    let mut fx = Fixture::new().await;
    let mac = executor("mac", "macos");
    let id = fx.run(json!({"target": "mac", "command": "true"})).await;
    // The call waits for the answer to `resolve_executor`. Abort it now.
    let (rid, body) = fx.server.request().await;
    assert!(matches!(body, RunnerRequest::ResolveExecutor { .. }));
    let (status, _) = fx
        .http("POST", &format!("/exec/{id}/abort"), Some(json!({})))
        .await;
    assert_eq!(status, 200);
    fx.server.respond(
        &rid,
        RunnerResponse::Executor {
            executor: mac.clone(),
        },
    );
    let result = fx.result(&id).await;
    assert_eq!(result["status"], "cancelled", "{result}");
    // The runner sent nothing more: a ping of the runner side would show a stray message.
    let more = tokio::time::timeout(Duration::from_millis(300), fx.server.from_runner.recv()).await;
    assert!(more.is_err(), "unexpected message: {more:?}");
}
