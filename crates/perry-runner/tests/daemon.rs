//! Integration tests: the daemon runs in-process with the fake pi, and the
//! `RunnerClient` talks to it over a real WebSocket. No network, no LLM key.
#![cfg(feature = "client")]

use std::path::{Path, PathBuf};
use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use perry_protocol::client_ws::ResyncStatus;
use perry_protocol::rest::UiResponse;
use perry_protocol::runner::{
    FsOp, FsResult, GitOp, GitResult, LayerFile, RunnerToServer, ServerToRunner,
};
use perry_protocol::{ConfigScope, RUNNER_PROTOCOL_VERSION, RequestId, SessionId, SessionStatus};
use perry_runner::client::{ClientConfig, ClientError, ClientEvent, RunnerClient, StartSession};
use perry_runner::{Daemon, DaemonConfig};
use serde_json::{Value, json};
use tempfile::TempDir;
use tokio::sync::mpsc::Receiver;
use tokio_tungstenite::tungstenite::Message;

const TOKEN: &str = "test-token-123";

fn fake_pi() -> PathBuf {
    let exe = std::env::current_exe().unwrap();
    // The example is in target/debug/examples. The test program is in target/debug/deps, or
    // deeper in target/debug/build with the build layout of newer cargo versions.
    let name = format!("fake_pi{}", std::env::consts::EXE_SUFFIX);
    let path = exe
        .ancestors()
        .map(|dir| dir.join("examples").join(&name))
        .find(|path| path.exists())
        .unwrap_or_else(|| exe.with_file_name("examples").join(&name));
    assert!(path.exists(), "build the fake pi first: {}", path.display());
    path
}

struct Fixture {
    dir: TempDir,
    addr: std::net::SocketAddr,
    daemon: Daemon,
    serve: tokio::task::JoinHandle<()>,
}

impl Fixture {
    async fn new() -> Self {
        Self::with(|_| {}).await
    }

    async fn with(tweak: impl FnOnce(&mut DaemonConfig)) -> Self {
        let dir = TempDir::new().unwrap();
        let ws = dir.path().join("ws");
        std::fs::create_dir_all(&ws).unwrap();
        let mut config = DaemonConfig::new(TOKEN, &ws);
        config.ssh_root = dir.path().join("ssh");
        config.pi_bin = fake_pi();
        config.supervisor.stop_grace = Duration::from_secs(2);
        tweak(&mut config);
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let daemon = Daemon::new(config);
        let d = daemon.clone();
        let serve = tokio::spawn(async move {
            let _ = d.serve(listener).await;
        });
        Self {
            dir,
            addr,
            daemon,
            serve,
        }
    }

    fn ws(&self) -> PathBuf {
        self.dir.path().join("ws")
    }

    fn url(&self) -> String {
        format!("ws://{}", self.addr)
    }

    fn client_config(&self) -> ClientConfig {
        let mut c = ClientConfig::new(self.url(), TOKEN);
        c.backoff_min = Duration::from_millis(50);
        c.backoff_max = Duration::from_millis(200);
        c.connect_timeout = Duration::from_secs(5);
        c
    }

    async fn client(&self) -> (RunnerClient, Receiver<ClientEvent>) {
        let (client, mut rx) = RunnerClient::connect(self.client_config()).await.unwrap();
        assert!(matches!(next(&mut rx).await, ClientEvent::Connected { .. }));
        (client, rx)
    }

    async fn finish(self) {
        self.serve.abort();
        self.daemon.shutdown().await;
    }
}

async fn next(rx: &mut Receiver<ClientEvent>) -> ClientEvent {
    tokio::time::timeout(Duration::from_secs(10), rx.recv())
        .await
        .expect("timeout while waiting for a client event")
        .expect("event channel closed")
}

/// Collect events until one matches. The matching event is the last item.
async fn until(
    rx: &mut Receiver<ClientEvent>,
    pred: impl Fn(&ClientEvent) -> bool,
) -> Vec<ClientEvent> {
    let mut all = Vec::new();
    loop {
        let e = next(rx).await;
        let done = pred(&e);
        all.push(e);
        if done {
            return all;
        }
    }
}

fn event_type(e: &ClientEvent) -> Option<&str> {
    match e {
        ClientEvent::SessionEvent { event, .. } => event["type"].as_str(),
        _ => None,
    }
}

fn is_settled(e: &ClientEvent) -> bool {
    event_type(e) == Some("agent_settled")
}

fn seqs(events: &[ClientEvent]) -> Vec<u64> {
    events
        .iter()
        .filter_map(|e| match e {
            ClientEvent::SessionEvent { seq, .. } => Some(*seq),
            _ => None,
        })
        .collect()
}

fn states(events: &[ClientEvent]) -> Vec<(SessionStatus, bool)> {
    events
        .iter()
        .filter_map(|e| match e {
            ClientEvent::SessionState {
                status,
                process_alive,
                ..
            } => Some((*status, *process_alive)),
            _ => None,
        })
        .collect()
}

fn git(cwd: &Path, args: &[&str]) {
    let out = std::process::Command::new("git")
        .args(args)
        .current_dir(cwd)
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_AUTHOR_NAME", "Test")
        .env("GIT_AUTHOR_EMAIL", "test@example.invalid")
        .env("GIT_COMMITTER_NAME", "Test")
        .env("GIT_COMMITTER_EMAIL", "test@example.invalid")
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
}

/// A source repository with one commit on `main`.
fn source_repo(dir: &Path) -> PathBuf {
    let p = dir.join("source");
    std::fs::create_dir_all(&p).unwrap();
    git(&p, &["init", "-q", "-b", "main"]);
    std::fs::write(p.join("a.txt"), "a\n").unwrap();
    git(&p, &["add", "."]);
    git(&p, &["commit", "-q", "-m", "first"]);
    p
}

fn layer(scope: ConfigScope, path: &str, content: Option<&str>) -> LayerFile {
    LayerFile {
        scope,
        path: path.to_owned(),
        content: content.map(str::to_owned),
    }
}

fn prompt(text: &str) -> Value {
    json!({"type": "prompt", "message": text})
}

async fn start(client: &RunnerClient, cwd: &Path) -> SessionId {
    let sid = SessionId::new();
    client
        .start_session(
            sid,
            StartSession {
                cwd: cwd.display().to_string(),
                model: Some("fake-model".into()),
                ..StartSession::default()
            },
        )
        .await
        .unwrap();
    sid
}

/// The acceptance flow: layers, clone, worktree, session, prompt, events,
/// resync, UI request, archive.
#[tokio::test]
async fn full_flow() {
    let fx = Fixture::new().await;
    let (client, mut rx) = fx.client().await;
    let ws = fx.ws();

    // Write layers. A second message with only one file keeps the other files.
    client
        .write_layers(vec![
            layer(ConfigScope::Global, "AGENTS.md", Some("# global")),
            layer(ConfigScope::Workspace, "AGENTS.md", Some("# workspace")),
            layer(ConfigScope::Workspace, "settings.json", Some("{\"a\":1}")),
        ])
        .await
        .unwrap();
    assert_eq!(
        std::fs::read_to_string(ws.join(".agent/AGENTS.md")).unwrap(),
        "# global"
    );
    assert_eq!(
        std::fs::read_to_string(ws.join("AGENTS.md")).unwrap(),
        "# workspace"
    );
    // A provider key that is already in auth.json survives a layer update.
    std::fs::write(
        ws.join(".agent/auth.json"),
        r#"{"openai":{"type":"api_key","key":"sk-keep"}}"#,
    )
    .unwrap();
    client
        .write_layers(vec![layer(
            ConfigScope::Workspace,
            "settings.json",
            Some("{\"a\":2}"),
        )])
        .await
        .unwrap();
    let settings: Value =
        serde_json::from_slice(&std::fs::read(ws.join(".agent/settings.json")).unwrap()).unwrap();
    assert_eq!(settings["a"], 2);
    assert_eq!(
        std::fs::read_to_string(ws.join(".agent/AGENTS.md")).unwrap(),
        "# global",
        "the global layer stays"
    );
    let auth: Value =
        serde_json::from_slice(&std::fs::read(ws.join(".agent/auth.json")).unwrap()).unwrap();
    assert_eq!(auth["openai"]["key"], "sk-keep");
    // A delete removes the file and the generated output.
    client
        .write_layers(vec![layer(ConfigScope::Workspace, "AGENTS.md", None)])
        .await
        .unwrap();
    assert!(!ws.join("AGENTS.md").exists());

    // Clone a local repository and make a worktree.
    let source = source_repo(fx.dir.path());
    let project = ws.join("projects/app");
    let cloned = client
        .git(GitOp::Clone {
            url: source.display().to_string(),
            path: project.display().to_string(),
            branch: None,
        })
        .await
        .unwrap();
    assert_eq!(
        cloned,
        GitResult::Clone {
            default_branch: "main".into()
        }
    );
    let wt = ws.join("worktrees/app/fix");
    client
        .git(GitOp::WorktreeAdd {
            repo_path: project.display().to_string(),
            worktree_path: wt.display().to_string(),
            branch: "perry/fix".into(),
            base_branch: "main".into(),
        })
        .await
        .unwrap();
    let status = client
        .git(GitOp::Status {
            worktree_path: wt.display().to_string(),
            base_branch: "main".into(),
        })
        .await
        .unwrap();
    match status {
        GitResult::Status { status } => {
            assert_eq!(status.branch, "perry/fix");
            assert_eq!(
                (status.ahead, status.behind, status.changed_files),
                (0, 0, 0)
            );
        }
        other => panic!("unexpected {other:?}"),
    }

    // The file system operations run in the worktree. No pi process is needed.
    std::fs::write(wt.join("a.txt"), "a\nb\n").unwrap();
    let cwd = wt.display().to_string();
    match client.fs(cwd.clone(), FsOp::Changes).await.unwrap() {
        FsResult::Changes { items } => {
            assert_eq!(items.len(), 1);
            assert_eq!(items[0].path, "a.txt");
            assert_eq!(items[0].additions, Some(1));
        }
        other => panic!("unexpected {other:?}"),
    }
    match client
        .fs(
            cwd.clone(),
            FsOp::List {
                path: String::new(),
            },
        )
        .await
        .unwrap()
    {
        FsResult::List { items, truncated } => {
            assert!(!truncated);
            assert_eq!(items.len(), 1);
        }
        other => panic!("unexpected {other:?}"),
    }
    let err = client
        .fs(
            cwd,
            FsOp::Read {
                path: "../x".into(),
            },
        )
        .await
        .unwrap_err();
    assert!(
        matches!(&err, perry_runner::client::ClientError::Remote { code, .. } if code == "invalid_path"),
        "{err:?}"
    );
    std::fs::write(wt.join("a.txt"), "a\n").unwrap();

    // Start a session in the worktree. The index data comes back.
    let sid = SessionId::new();
    let started = client
        .start_session(
            sid,
            StartSession {
                cwd: wt.display().to_string(),
                model: Some("fake-model".into()),
                ..StartSession::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(started.pi_session_id.as_deref(), Some("fake"));
    let file = PathBuf::from(started.pi_session_file.expect("session file"));
    assert!(file.starts_with(ws.join("sessions")) && file.exists());

    // Prompt and stream events. The seq numbers are 1, 2, 3 ... with no gap.
    let resp = client.rpc(sid, prompt("hello")).await.unwrap();
    assert_eq!(resp["success"], true);
    let events = until(&mut rx, is_settled).await;
    let all = seqs(&events);
    assert_eq!(all, (1..=all.len() as u64).collect::<Vec<_>>());
    assert!(all.len() >= 5);
    let st = states(&events);
    assert!(st.contains(&(SessionStatus::Running, true)), "{st:?}");
    // Wait for the state change to idle (it follows agent_settled).
    let tail = until(&mut rx, |e| {
        matches!(
            e,
            ClientEvent::SessionState {
                status: SessionStatus::Idle,
                ..
            }
        )
    })
    .await;
    assert!(!tail.is_empty());
    let last = *all.last().unwrap();

    // Resync from seq 2: the events 3..=last come back as replay, in order.
    let outcome = client.resync(sid, 2).await.unwrap();
    assert_eq!(outcome.status, ResyncStatus::Replayed);
    assert_eq!(outcome.last_seq, last);
    let replay = until(
        &mut rx,
        |e| matches!(e, ClientEvent::SessionEvent { seq, .. } if *seq == last),
    )
    .await;
    assert_eq!(seqs(&replay), (3..=last).collect::<Vec<_>>());
    assert!(
        replay
            .iter()
            .all(|e| matches!(e, ClientEvent::SessionEvent { replay: true, .. }))
    );

    // UI request: the dialog goes to the client, the answer goes to pi.
    client.rpc(sid, prompt("ui")).await.unwrap();
    let got = until(&mut rx, |e| matches!(e, ClientEvent::UiRequest { .. })).await;
    let request_id = match got.last().unwrap() {
        ClientEvent::UiRequest { request, .. } => request["id"].as_str().unwrap().to_owned(),
        _ => unreachable!(),
    };
    // The state can come before or after the request. Both orders are right.
    if !states(&got).contains(&(SessionStatus::WaitingUi, true)) {
        until(&mut rx, |e| {
            matches!(
                e,
                ClientEvent::SessionState {
                    status: SessionStatus::WaitingUi,
                    ..
                }
            )
        })
        .await;
    }
    client
        .ui_response(
            sid,
            request_id.clone(),
            UiResponse {
                confirmed: Some(true),
                ..UiResponse::default()
            },
        )
        .await
        .unwrap();
    let done = until(&mut rx, is_settled).await;
    assert!(done.iter().any(|e| matches!(e,
        ClientEvent::SessionEvent { event, .. } if event.to_string().contains("confirmed:true"))));
    // A second answer fails: the first answer wins.
    let again = client
        .ui_response(
            sid,
            request_id,
            UiResponse {
                confirmed: Some(false),
                ..UiResponse::default()
            },
        )
        .await;
    assert!(
        matches!(again, Err(ClientError::Remote { ref code, .. }) if code == "ui_request_not_pending")
    );

    // Archive: stop the process, then remove the worktree. The branch has no
    // new commits, so it is deleted.
    client.stop_session(sid).await.unwrap();
    let stopped = until(&mut rx, |e| {
        matches!(
            e,
            ClientEvent::SessionState {
                status: SessionStatus::Stopped,
                ..
            }
        )
    })
    .await;
    assert!(
        stopped
            .iter()
            .any(|e| event_type(e) == Some("perry_session_stopped"))
    );
    let removed = client
        .git(GitOp::WorktreeRemove {
            repo_path: project.display().to_string(),
            worktree_path: wt.display().to_string(),
            branch: "perry/fix".into(),
            base_branch: "main".into(),
        })
        .await
        .unwrap();
    assert_eq!(removed, GitResult::WorktreeRemove { branch_kept: false });
    assert!(!wt.exists());
    // A second removal is safe.
    let again = client
        .git(GitOp::WorktreeRemove {
            repo_path: project.display().to_string(),
            worktree_path: wt.display().to_string(),
            branch: "perry/fix".into(),
            base_branch: "main".into(),
        })
        .await
        .unwrap();
    assert_eq!(again, GitResult::WorktreeRemove { branch_kept: false });

    client.shutdown().await;
    fx.finish().await;
}

#[tokio::test]
async fn a_wrong_token_is_rejected() {
    let fx = Fixture::new().await;
    let (mut ws, _) = tokio_tungstenite::connect_async(fx.url()).await.unwrap();
    let hello = ServerToRunner::Hello {
        token: "wrong".into(),
        protocol: RUNNER_PROTOCOL_VERSION,
    };
    ws.send(Message::text(serde_json::to_string(&hello).unwrap()))
        .await
        .unwrap();
    let frame = ws.next().await.unwrap().unwrap();
    let msg: RunnerToServer = serde_json::from_str(frame.to_text().unwrap()).unwrap();
    assert!(
        matches!(msg, RunnerToServer::Error { id: None, ref code, .. } if code == "unauthorized")
    );
    // The runner closes the connection.
    loop {
        match ws.next().await {
            None | Some(Err(_)) | Some(Ok(Message::Close(_))) => break,
            Some(Ok(_)) => {}
        }
    }
    // The client does not connect with a wrong token.
    let mut config = fx.client_config();
    config.token = "wrong".into();
    config.connect_timeout = Duration::from_millis(600);
    let r = RunnerClient::connect(config).await;
    assert!(matches!(r, Err(ClientError::NotConnected)));
    // A request before the hello is rejected as well.
    let (mut ws, _) = tokio_tungstenite::connect_async(fx.url()).await.unwrap();
    ws.send(Message::text(
        serde_json::to_string(&ServerToRunner::Ping { id: RequestId(1) }).unwrap(),
    ))
    .await
    .unwrap();
    let frame = ws.next().await.unwrap().unwrap();
    assert!(frame.to_text().unwrap().contains("hello_required"));
    fx.finish().await;
}

#[tokio::test]
async fn a_protocol_mismatch_is_rejected() {
    let fx = Fixture::new().await;
    let (mut ws, _) = tokio_tungstenite::connect_async(fx.url()).await.unwrap();
    let hello = ServerToRunner::Hello {
        token: TOKEN.into(),
        protocol: RUNNER_PROTOCOL_VERSION + 1,
    };
    ws.send(Message::text(serde_json::to_string(&hello).unwrap()))
        .await
        .unwrap();
    let frame = ws.next().await.unwrap().unwrap();
    assert!(frame.to_text().unwrap().contains("protocol_mismatch"));
    fx.finish().await;
}

/// Open a raw WebSocket and do the handshake.
async fn raw(
    fx: &Fixture,
) -> tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>> {
    let (mut ws, _) = tokio_tungstenite::connect_async(fx.url()).await.unwrap();
    let hello = ServerToRunner::Hello {
        token: TOKEN.into(),
        protocol: RUNNER_PROTOCOL_VERSION,
    };
    ws.send(Message::text(serde_json::to_string(&hello).unwrap()))
        .await
        .unwrap();
    let msg = raw_next(&mut ws).await;
    assert!(matches!(msg, RunnerToServer::HelloAck { .. }), "{msg:?}");
    ws
}

async fn raw_next(
    ws: &mut tokio_tungstenite::WebSocketStream<
        tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>,
    >,
) -> RunnerToServer {
    loop {
        let frame = tokio::time::timeout(Duration::from_secs(10), ws.next())
            .await
            .expect("timeout")
            .expect("closed")
            .expect("error");
        if let Message::Text(t) = frame {
            return serde_json::from_str(t.as_str()).unwrap();
        }
    }
}

async fn raw_send(
    ws: &mut tokio_tungstenite::WebSocketStream<
        tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>,
    >,
    msg: ServerToRunner,
) {
    ws.send(Message::text(serde_json::to_string(&msg).unwrap()))
        .await
        .unwrap();
}

#[tokio::test]
async fn a_new_connection_replaces_the_old_one() {
    let fx = Fixture::new().await;
    let mut first = raw(&fx).await;
    let mut second = raw(&fx).await;
    // The first connection ends.
    loop {
        match tokio::time::timeout(Duration::from_secs(5), first.next())
            .await
            .expect("the old connection must close")
        {
            None | Some(Err(_)) | Some(Ok(Message::Close(_))) => break,
            Some(Ok(_)) => {}
        }
    }
    // The second one works.
    raw_send(&mut second, ServerToRunner::Ping { id: RequestId(7) }).await;
    assert!(matches!(
        raw_next(&mut second).await,
        RunnerToServer::Pong { id: RequestId(7) }
    ));
    fx.finish().await;
}

#[tokio::test]
async fn an_unknown_or_bad_request_with_an_id_gets_unsupported_at_once() {
    let fx = Fixture::new().await;
    let mut ws = raw(&fx).await;
    let text = |t: &str| Message::text(t.to_owned());
    // A request type that this runner does not know.
    ws.send(text(r#"{"type":"future_op","id":41,"x":1}"#))
        .await
        .unwrap();
    match raw_next(&mut ws).await {
        RunnerToServer::Error { id, code, .. } => {
            assert_eq!(id, Some(RequestId(41)));
            assert_eq!(code, "unsupported");
        }
        other => panic!("{other:?}"),
    }
    // A known type with bad fields.
    ws.send(text(r#"{"type":"fs","id":42,"cwd":7}"#))
        .await
        .unwrap();
    match raw_next(&mut ws).await {
        RunnerToServer::Error { id, code, .. } => {
            assert_eq!(id, Some(RequestId(42)));
            assert_eq!(code, "unsupported");
        }
        other => panic!("{other:?}"),
    }
    // No id, or an id that is not a number: `bad_message` without an id.
    for bad in [
        r#"{"type":"future_op"}"#,
        r#"{"type":"future_op","id":"x"}"#,
    ] {
        ws.send(text(bad)).await.unwrap();
        match raw_next(&mut ws).await {
            RunnerToServer::Error { id, code, .. } => {
                assert_eq!(id, None);
                assert_eq!(code, "bad_message");
            }
            other => panic!("{other:?}"),
        }
    }
    // The connection still works.
    raw_send(&mut ws, ServerToRunner::Ping { id: RequestId(43) }).await;
    assert!(matches!(
        raw_next(&mut ws).await,
        RunnerToServer::Pong { id: RequestId(43) }
    ));
    fx.finish().await;
}

#[tokio::test]
async fn concurrent_requests_get_their_own_responses() {
    let fx = Fixture::new().await;
    let (client, _rx) = fx.client().await;
    let source = source_repo(fx.dir.path());
    let sid = start(&client, fx.dir.path()).await;
    let mut tasks = Vec::new();
    for i in 0..20 {
        let c = client.clone();
        let source = source.clone();
        tasks.push(tokio::spawn(async move {
            match i % 3 {
                0 => {
                    c.ping().await.unwrap();
                }
                1 => {
                    let r = c.rpc(sid, json!({"type": "get_state"})).await.unwrap();
                    assert_eq!(r["command"], "get_state");
                }
                _ => {
                    // A git request that fails: the error must reach this caller.
                    let r = c
                        .git(GitOp::Status {
                            worktree_path: source.join("missing").display().to_string(),
                            base_branch: "main".into(),
                        })
                        .await;
                    assert!(matches!(r, Err(ClientError::Remote { .. })));
                }
            }
        }));
    }
    for t in tasks {
        t.await.unwrap();
    }
    client.shutdown().await;
    fx.finish().await;
}

#[tokio::test]
async fn unknown_session_and_bad_input_give_errors() {
    let fx = Fixture::new().await;
    let (client, _rx) = fx.client().await;
    let r = client.rpc(SessionId::new(), prompt("x")).await;
    assert!(matches!(r, Err(ClientError::Remote { ref code, .. }) if code == "unknown_session"));
    let r = client.resync(SessionId::new(), 0).await;
    assert!(matches!(r, Err(ClientError::Remote { ref code, .. }) if code == "unknown_session"));
    let r = client
        .git(GitOp::Init {
            path: "relative/path".into(),
            default_branch: "main".into(),
        })
        .await;
    assert!(matches!(r, Err(ClientError::Remote { ref code, .. }) if code == "invalid_input"));
    let r = client
        .write_layers(vec![layer(ConfigScope::Global, "../evil", Some("x"))])
        .await;
    assert!(matches!(r, Err(ClientError::Remote { ref code, .. }) if code == "layers_failed"));
    client.shutdown().await;
    fx.finish().await;
}

#[tokio::test]
async fn initial_commit_repairs_an_unborn_repository() {
    let fx = Fixture::new().await;
    let (client, _rx) = fx.client().await;
    let repo = fx.ws().join("projects/old");
    std::fs::create_dir_all(&repo).unwrap();
    git(&repo, &["init", "-q", "-b", "main"]);
    let op = || GitOp::InitialCommit {
        repo_path: repo.display().to_string(),
    };
    assert_eq!(
        client.git(op()).await.unwrap(),
        GitResult::InitialCommit { created: true }
    );
    assert_eq!(
        client.git(op()).await.unwrap(),
        GitResult::InitialCommit { created: false }
    );
    let r = client
        .git(GitOp::InitialCommit {
            repo_path: "relative".into(),
        })
        .await;
    assert!(matches!(r, Err(ClientError::Remote { ref code, .. }) if code == "invalid_input"));
    client.shutdown().await;
    fx.finish().await;
}

#[tokio::test]
async fn git_errors_do_not_leak_a_token() {
    let fx = Fixture::new().await;
    let (client, _rx) = fx.client().await;
    let r = client
        .git(GitOp::Clone {
            url: "http://user:s3cr3t-token@127.0.0.1:1/x.git".into(),
            path: fx.ws().join("projects/x").display().to_string(),
            branch: None,
        })
        .await;
    match r {
        Err(ClientError::Remote { code, message }) => {
            assert_eq!(code, "git_failed");
            assert!(!message.contains("s3cr3t-token"), "{message}");
        }
        other => panic!("unexpected {other:?}"),
    }
    client.shutdown().await;
    fx.finish().await;
}

#[tokio::test]
async fn a_prompt_for_a_busy_session_is_queued() {
    let fx = Fixture::new().await;
    let (client, mut rx) = fx.client().await;
    let sid = start(&client, fx.dir.path()).await;
    client.rpc(sid, prompt("long")).await.unwrap();
    until(&mut rx, |e| event_type(e) == Some("agent_start")).await;
    // A plain prompt during the run: the runner adds streamingBehavior.
    let r = client.rpc(sid, prompt("more")).await.unwrap();
    assert_eq!(r["success"], true, "{r}");
    assert_eq!(r["data"]["disposition"], "queued");
    // An explicit steer is kept as it is.
    let r = client
        .rpc(
            sid,
            json!({"type": "prompt", "message": "s", "streamingBehavior": "steer"}),
        )
        .await
        .unwrap();
    assert_eq!(r["success"], true);
    // `get_entries` has the queue at the mark (a reload shows it). Other commands do not.
    until(&mut rx, |e| {
        event_type(e) == Some("queue_update")
            && matches!(e, ClientEvent::SessionEvent { event, .. } if event["steering"] == json!(["s"]))
    })
    .await;
    let (_, mark) = client
        .rpc_marked(sid, json!({"type": "get_entries"}))
        .await
        .unwrap();
    let queue = mark.queue.expect("a queue with the entries");
    assert_eq!(queue.steering, vec!["s".to_owned()]);
    assert_eq!(queue.follow_up, vec!["more".to_owned()]);
    let (_, mark) = client
        .rpc_marked(sid, json!({"type": "get_state"}))
        .await
        .unwrap();
    assert!(mark.queue.is_none());
    // An abort clears the queue.
    client.rpc(sid, json!({"type": "abort"})).await.unwrap();
    until(&mut rx, is_settled).await;
    let (_, mark) = client
        .rpc_marked(sid, json!({"type": "get_entries"}))
        .await
        .unwrap();
    assert!(mark.queue.expect("a queue with the entries").is_empty());
    client.shutdown().await;
    fx.finish().await;
}

#[tokio::test]
async fn a_small_buffer_gives_a_gap() {
    let fx = Fixture::with(|c| c.supervisor.buffer_capacity = 4).await;
    let (client, mut rx) = fx.client().await;
    let sid = start(&client, fx.dir.path()).await;
    client.rpc(sid, prompt("hello")).await.unwrap();
    until(&mut rx, is_settled).await;
    let outcome = client.resync(sid, 0).await.unwrap();
    assert_eq!(outcome.status, ResyncStatus::Gap);
    let got = until(&mut rx, |e| matches!(e, ClientEvent::Gap { .. })).await;
    assert!(
        matches!(got.last(), Some(ClientEvent::Gap { last_seq, .. }) if *last_seq == outcome.last_seq)
    );
    client.shutdown().await;
    fx.finish().await;
}

/// `replay` returns the events in the answer. The event channel and the tracked `seq` stay as they are.
#[tokio::test]
async fn replay_returns_events_without_the_event_channel() {
    let fx = Fixture::new().await;
    let (client, mut rx) = fx.client().await;
    let sid = start(&client, fx.dir.path()).await;
    client.rpc(sid, prompt("hello")).await.unwrap();
    let events = until(&mut rx, is_settled).await;
    let last = *seqs(&events).last().unwrap();
    assert_eq!(client.last_seq(sid), Some(last));

    let got = client.replay(sid, 2, None).await.unwrap();
    assert_eq!(got.status, ResyncStatus::Replayed);
    assert_eq!(got.last_seq, last);
    let replayed: Vec<u64> = got.events.iter().map(|(s, _)| *s).collect();
    assert_eq!(replayed, (3..=last).collect::<Vec<_>>());
    // The tracked `seq` did not go back.
    assert_eq!(client.last_seq(sid), Some(last));
    // No replayed event came on the channel.
    assert!(
        tokio::time::timeout(Duration::from_millis(300), async {
            loop {
                if let Some(ClientEvent::SessionEvent { .. }) = rx.recv().await {
                    break;
                }
            }
        })
        .await
        .is_err()
    );
    // An unknown session gives an error.
    let err = client.replay(SessionId::new(), 0, None).await.unwrap_err();
    assert!(matches!(err, ClientError::Remote { ref code, .. } if code == "unknown_session"));
    client.shutdown().await;
    fx.finish().await;
}

#[tokio::test]
async fn replay_of_a_small_buffer_is_a_gap() {
    let fx = Fixture::with(|c| c.supervisor.buffer_capacity = 4).await;
    let (client, mut rx) = fx.client().await;
    let sid = start(&client, fx.dir.path()).await;
    client.rpc(sid, prompt("hello")).await.unwrap();
    until(&mut rx, is_settled).await;
    let got = client.replay(sid, 0, None).await.unwrap();
    assert_eq!(got.status, ResyncStatus::Gap);
    assert!(got.events.is_empty());
    client.shutdown().await;
    fx.finish().await;
}

/// The client loses its connection, and the runner makes events meanwhile.
/// After the reconnect the client gets each event once and in order.
#[tokio::test]
async fn reconnect_resyncs_without_loss_or_duplicates() {
    let fx = Fixture::new().await;
    let mut config = fx.client_config();
    config.backoff_min = Duration::from_millis(800);
    config.backoff_max = Duration::from_millis(800);
    let (client, mut rx) = RunnerClient::connect(config).await.unwrap();
    assert!(matches!(next(&mut rx).await, ClientEvent::Connected { .. }));
    let sid = start(&client, fx.dir.path()).await;
    client.rpc(sid, prompt("one")).await.unwrap();
    let first = until(&mut rx, is_settled).await;

    // Another connection takes over. The client sees the disconnect.
    let mut other = raw(&fx).await;
    let gone = until(&mut rx, |e| matches!(e, ClientEvent::Disconnected)).await;
    assert!(!gone.is_empty());
    // While the client is away, the other connection runs a prompt.
    raw_send(
        &mut other,
        ServerToRunner::Rpc {
            id: RequestId(1),
            session_id: sid,
            command: prompt("two"),
        },
    )
    .await;
    loop {
        if let RunnerToServer::SessionEvent { event, .. } = raw_next(&mut other).await
            && event["type"] == "agent_settled"
        {
            break;
        }
    }
    drop(other);

    // The client reconnects, resyncs and gets the missed events.
    let second = until(&mut rx, |e| {
        is_settled(e) && matches!(e, ClientEvent::SessionEvent { replay: true, .. })
    })
    .await;
    let first_seqs = seqs(&first);
    let second_seqs = seqs(&second);
    let start_second = *first_seqs.last().unwrap() + 1;
    assert_eq!(
        second_seqs,
        (start_second..start_second + second_seqs.len() as u64).collect::<Vec<_>>(),
        "no loss and no duplicate"
    );
    assert!(
        second
            .iter()
            .any(|e| matches!(e, ClientEvent::Connected { .. }))
    );

    // Requests work again.
    client.ping().await.unwrap();
    client.shutdown().await;
    fx.finish().await;
}

/// A dialog that waits for an answer is sent again after a reconnect.
#[tokio::test]
async fn pending_ui_request_comes_again_after_a_reconnect() {
    let fx = Fixture::new().await;
    let (client, mut rx) = fx.client().await;
    let sid = start(&client, fx.dir.path()).await;
    client.rpc(sid, prompt("ui")).await.unwrap();
    until(&mut rx, |e| matches!(e, ClientEvent::UiRequest { .. })).await;

    // A raw connection takes over. It gets the pending request and the state.
    let mut other = raw(&fx).await;
    let mut got_request = false;
    let mut got_state = false;
    while !(got_request && got_state) {
        match raw_next(&mut other).await {
            RunnerToServer::UiRequest { session_id, .. } => {
                assert_eq!(session_id, sid);
                got_request = true;
            }
            RunnerToServer::SessionState { status, .. } => {
                assert_eq!(status, SessionStatus::WaitingUi);
                got_state = true;
            }
            _ => {}
        }
    }
    drop(other);
    // The client comes back and gets it as well.
    let again = until(&mut rx, |e| matches!(e, ClientEvent::UiRequest { .. })).await;
    assert!(!again.is_empty());
    client
        .ui_response(
            sid,
            match again.last().unwrap() {
                ClientEvent::UiRequest { request, .. } => {
                    request["id"].as_str().unwrap().to_owned()
                }
                _ => unreachable!(),
            },
            UiResponse {
                cancelled: Some(true),
                ..UiResponse::default()
            },
        )
        .await
        .unwrap();
    client.shutdown().await;
    fx.finish().await;
}

#[tokio::test]
async fn a_session_survives_the_connection_and_resumes_after_stop() {
    let fx = Fixture::new().await;
    let (client, mut rx) = fx.client().await;
    let sid = start(&client, fx.dir.path()).await;
    client.rpc(sid, prompt("one")).await.unwrap();
    until(&mut rx, is_settled).await;
    client.stop_session(sid).await.unwrap();
    // start_session for a known session resumes it and keeps the seq numbers.
    let again = client
        .start_session(
            sid,
            StartSession {
                cwd: fx.dir.path().display().to_string(),
                ..StartSession::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(again.pi_session_id.as_deref(), Some("fake"));
    client.rpc(sid, prompt("two")).await.unwrap();
    let more = until(&mut rx, |e| {
        is_settled(e) && client.last_seq(sid).unwrap_or(0) > 10
    })
    .await;
    assert!(!seqs(&more).is_empty());
    client.shutdown().await;
    fx.finish().await;
}

#[tokio::test]
async fn healthz_answers_with_plain_http() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let fx = Fixture::new().await;
    let mut stream = tokio::net::TcpStream::connect(fx.addr).await.unwrap();
    stream
        .write_all(b"GET /healthz HTTP/1.1\r\nHost: x\r\n\r\n")
        .await
        .unwrap();
    let mut text = String::new();
    tokio::time::timeout(Duration::from_secs(5), stream.read_to_string(&mut text))
        .await
        .unwrap()
        .unwrap();
    assert!(text.starts_with("HTTP/1.1 200 OK"), "{text}");
    assert!(text.ends_with("ok\n"));
    // A WebSocket client still works on the same port.
    let (client, _rx) = fx.client().await;
    client.ping().await.unwrap();
    client.shutdown().await;
    fx.finish().await;
}

/// A pi process that exits on its own gives the state `error`, also for a
/// connection that opens after the exit.
#[tokio::test]
async fn a_crashed_session_is_an_error_for_a_later_connection() {
    let fx = Fixture::new().await;
    let mut first = raw(&fx).await;
    let sid = SessionId::new();
    raw_send(
        &mut first,
        ServerToRunner::StartSession {
            id: RequestId(1),
            session_id: sid,
            cwd: fx.dir.path().display().to_string(),
            pi_session_file: None,
            model: None,
            env: Default::default(),
            delegate: false,
            fork_from: None,
            side_chat_of: None,
        },
    )
    .await;
    loop {
        if matches!(
            raw_next(&mut first).await,
            RunnerToServer::SessionStarted { .. }
        ) {
            break;
        }
    }
    raw_send(
        &mut first,
        ServerToRunner::Rpc {
            id: RequestId(2),
            session_id: sid,
            command: prompt("exit"),
        },
    )
    .await;
    loop {
        if let RunnerToServer::SessionState { status, .. } = raw_next(&mut first).await
            && status == SessionStatus::Error
        {
            break;
        }
    }
    // A new connection learns the state from the supervisor.
    let mut second = raw(&fx).await;
    loop {
        if let RunnerToServer::SessionState {
            status,
            process_alive,
            ..
        } = raw_next(&mut second).await
        {
            assert_eq!(status, SessionStatus::Error);
            assert!(!process_alive);
            break;
        }
    }
    fx.finish().await;
}

#[tokio::test]
async fn sync_config_over_the_wire() {
    let fx = Fixture::new().await;
    let (client, _rx) = fx.client().await;
    let ws = fx.ws();
    client
        .sync_config(
            vec![layer(ConfigScope::Global, "AGENTS.md", Some("# g"))],
            perry_protocol::runner::RunnerSecrets {
                provider_keys: [("anthropic".to_owned(), "k".to_owned())].into(),
                git_credentials: Vec::new(),
            },
            None,
        )
        .await
        .unwrap();
    assert_eq!(
        std::fs::read_to_string(ws.join(".agent/AGENTS.md")).unwrap(),
        "# g"
    );
    let auth: Value =
        serde_json::from_slice(&std::fs::read(ws.join(".agent/auth.json")).unwrap()).unwrap();
    assert_eq!(auth["anthropic"]["key"], "k");
    let r = client
        .sync_config(
            vec![layer(ConfigScope::Global, "auth.json", Some("{}"))],
            Default::default(),
            None,
        )
        .await;
    assert!(matches!(r, Err(ClientError::Remote { ref code, .. }) if code == "invalid_input"));
    client.shutdown().await;
    fx.finish().await;
}

#[tokio::test]
async fn sync_dotfiles_over_the_wire() {
    use perry_protocol::dotfiles::DotfileEntry;
    let home = TempDir::new().unwrap();
    let home_path = home.path().to_owned();
    let fx = Fixture::with(|c| c.home_dir = Some(home_path)).await;
    let (client, _rx) = fx.client().await;
    let file = |path: &str, content: &str| DotfileEntry {
        path: path.to_owned(),
        content: content.to_owned(),
    };
    client
        .sync_dotfiles(vec![
            file(".gitconfig", "[a]\n"),
            file(".ssh/config", "Host x"),
        ])
        .await
        .unwrap();
    assert_eq!(
        std::fs::read_to_string(home.path().join(".gitconfig")).unwrap(),
        "[a]\n"
    );
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(home.path().join(".ssh/config"))
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o600);
    }
    // The manifest is on the workspace volume, not in the home.
    assert!(fx.ws().join(".perry/dotfiles.json").exists());
    // A file that is not in the new set is removed.
    client
        .sync_dotfiles(vec![file(".gitconfig", "[a]\n")])
        .await
        .unwrap();
    assert!(!home.path().join(".ssh/config").exists());
    // A path outside the rules is refused and nothing changes.
    let r = client
        .sync_dotfiles(vec![file("../x", "1"), file(".gitconfig", "[b]\n")])
        .await;
    assert!(matches!(r, Err(ClientError::Remote { ref code, .. }) if code == "invalid_input"));
    assert_eq!(
        std::fs::read_to_string(home.path().join(".gitconfig")).unwrap(),
        "[a]\n"
    );
    client.shutdown().await;
    fx.finish().await;
}

#[tokio::test]
async fn sync_dotfiles_needs_a_home_folder() {
    let fx = Fixture::new().await;
    let (client, _rx) = fx.client().await;
    // An empty set needs no home.
    client.sync_dotfiles(Vec::new()).await.unwrap();
    let file = perry_protocol::dotfiles::DotfileEntry {
        path: ".a".to_owned(),
        content: "1".to_owned(),
    };
    let r = client.sync_dotfiles(vec![file]).await;
    assert!(matches!(r, Err(ClientError::Remote { ref code, .. }) if code == "dotfiles_failed"));
    client.shutdown().await;
    fx.finish().await;
}

/// A pi program for the model query tests. It runs the fake pi and logs each start.
/// A file `fail` in the fixture dir makes `get_available_models` fail.
fn model_pi(dir: &Path) -> PathBuf {
    use std::os::unix::fs::PermissionsExt;
    let script = dir.join("model-pi.sh");
    let body = format!(
        "#!/bin/sh\nexport FAKE_PI_LOG='{log}'\n[ -f '{fail}' ] && export FAKE_PI_MODELS_FAIL=1\n[ -f '{exit}' ] && export FAKE_PI_MODELS_EXIT=1\nexec '{pi}' \"$@\"\n",
        log = dir.join("models.log").display(),
        fail = dir.join("fail").display(),
        exit = dir.join("exit").display(),
        pi = fake_pi().display(),
    );
    std::fs::write(&script, body).unwrap();
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
    script
}

fn model_starts(dir: &Path) -> Vec<Value> {
    std::fs::read_to_string(dir.join("models.log"))
        .unwrap_or_default()
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect()
}

#[tokio::test]
async fn models_with_levels_from_a_short_process() {
    let tmp = TempDir::new().unwrap();
    let pi = model_pi(tmp.path());
    let fx = Fixture::with(move |c| c.pi_bin = pi).await;
    let (client, _rx) = fx.client().await;
    let cwd = fx.ws();
    let models = client.models(cwd.display().to_string()).await.unwrap();
    let ids: Vec<_> = models
        .iter()
        .map(|m| (m.provider.as_str(), m.id.as_str(), m.reasoning))
        .collect();
    assert_eq!(
        ids,
        [
            ("fast", "f1", false),
            ("deep", "d1", true),
            ("deep", "d2", true),
            ("deep", "broken", true)
        ]
    );
    assert_eq!(models[0].name, "Name f1");
    // The input types come from pi (WI-071).
    assert_eq!(models[0].input, ["text"]);
    assert!(!models[0].accepts_images());
    assert_eq!(models[0].thinking_levels, ["off"]);
    assert_eq!(models[1].thinking_levels, ["off", "low", "high"]);
    assert_eq!(
        models[2].thinking_levels,
        ["off", "low", "medium", "high", "max"]
    );
    // A model that pi cannot select keeps "off".
    assert_eq!(models[3].thinking_levels, ["off"]);
    // One short process, without a session file, in the agent dir of the runner.
    let starts = model_starts(tmp.path());
    assert_eq!(starts.len(), 1);
    let args: Vec<_> = starts[0]["args"].as_array().unwrap().iter().collect();
    assert!(args.contains(&&json!("--no-session")), "{args:?}");
    assert!(!args.contains(&&json!("--session-dir")), "{args:?}");
    assert_eq!(
        starts[0]["agentDir"],
        json!(cwd.join(".agent").display().to_string())
    );
    client.shutdown().await;
    fx.finish().await;
}

#[tokio::test]
async fn the_short_model_process_loads_the_perry_extension() {
    // The extension registers the providers that discover their models (WI-141). Without it
    // the model list of the workspace misses them.
    let tmp = TempDir::new().unwrap();
    let pi = model_pi(tmp.path());
    let extension = tmp.path().join("perry-extension.ts");
    std::fs::write(&extension, "export default function () {}\n").unwrap();
    let ext = extension.clone();
    let fx = Fixture::with(move |c| {
        c.pi_bin = pi;
        c.delegate_extension = Some(ext);
    })
    .await;
    let (client, _rx) = fx.client().await;
    client.models(fx.ws().display().to_string()).await.unwrap();
    let starts = model_starts(tmp.path());
    assert_eq!(starts.len(), 1);
    let args: Vec<String> = starts[0]["args"]
        .as_array()
        .unwrap()
        .iter()
        .map(|a| a.as_str().unwrap().to_owned())
        .collect();
    let at = args
        .iter()
        .position(|a| a == "--extension")
        .unwrap_or_else(|| panic!("no --extension in {args:?}"));
    assert_eq!(args[at + 1], extension.display().to_string());
    client.shutdown().await;
    fx.finish().await;
}

#[tokio::test]
async fn set_model_restarts_an_idle_process_that_does_not_know_the_model() {
    // A provider that discovers its models can list a model that the running pi did not
    // register. The runner restarts the idle process one time and sends `set_model` again.
    use std::os::unix::fs::PermissionsExt;
    let tmp = TempDir::new().unwrap();
    let script = tmp.path().join("new-model-pi.sh");
    std::fs::write(
        &script,
        format!(
            "#!/bin/sh\nexport FAKE_PI_LOG='{log}'\nexport FAKE_PI_NEW_MODEL_FLAG='{flag}'\nexec '{pi}' \"$@\"\n",
            log = tmp.path().join("models.log").display(),
            flag = tmp.path().join("new-model-flag").display(),
            pi = fake_pi().display(),
        ),
    )
    .unwrap();
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
    let fx = Fixture::with(move |c| c.pi_bin = script).await;
    let (client, _rx) = fx.client().await;
    let sid = SessionId::new();
    client
        .start_session(
            sid,
            StartSession {
                cwd: fx.ws().display().to_string(),
                ..StartSession::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(model_starts(tmp.path()).len(), 1);
    let resp = client
        .rpc(
            sid,
            json!({"type": "set_model", "provider": "deep", "modelId": "new"}),
        )
        .await
        .unwrap();
    assert_eq!(resp["success"], true, "{resp}");
    let starts = model_starts(tmp.path());
    assert_eq!(starts.len(), 2, "one restart");
    // The new process resumes the same session file.
    assert_eq!(starts[1]["sessionFile"], starts[0]["sessionFile"]);
    // A model that pi knows needs no restart.
    let resp = client
        .rpc(
            sid,
            json!({"type": "set_model", "provider": "deep", "modelId": "d1"}),
        )
        .await
        .unwrap();
    assert_eq!(resp["success"], true, "{resp}");
    assert_eq!(model_starts(tmp.path()).len(), 2);
    client.shutdown().await;
    fx.finish().await;
}

#[tokio::test]
async fn models_cache_for_each_cwd_and_drop_on_sync_config() {
    let tmp = TempDir::new().unwrap();
    let pi = model_pi(tmp.path());
    let fx = Fixture::with(move |c| c.pi_bin = pi).await;
    let (client, _rx) = fx.client().await;
    let a = fx.ws().display().to_string();
    let b = tmp.path().display().to_string();
    client.models(a.clone()).await.unwrap();
    client.models(a.clone()).await.unwrap();
    assert_eq!(
        model_starts(tmp.path()).len(),
        1,
        "the second call is cached"
    );
    client.models(b.clone()).await.unwrap();
    assert_eq!(
        model_starts(tmp.path()).len(),
        2,
        "another cwd, another process"
    );
    client
        .sync_config(Vec::new(), Default::default(), None)
        .await
        .unwrap();
    client.models(a.clone()).await.unwrap();
    client.models(b).await.unwrap();
    assert_eq!(
        model_starts(tmp.path()).len(),
        4,
        "sync_config drops the cache"
    );
    client.shutdown().await;
    fx.finish().await;
}

#[tokio::test]
async fn models_failure_is_an_error_and_is_not_cached() {
    let tmp = TempDir::new().unwrap();
    let pi = model_pi(tmp.path());
    let fx = Fixture::with(move |c| c.pi_bin = pi).await;
    let (client, _rx) = fx.client().await;
    let cwd = fx.ws().display().to_string();
    std::fs::write(tmp.path().join("fail"), "").unwrap();
    let r = client.models(cwd.clone()).await;
    assert!(
        matches!(&r, Err(ClientError::Remote { code, message })
            if code == "models_failed" && message.contains("No API key for provider")),
        "{r:?}"
    );
    // The process exits during the query.
    std::fs::remove_file(tmp.path().join("fail")).unwrap();
    std::fs::write(tmp.path().join("exit"), "").unwrap();
    let r = client.models(cwd.clone()).await;
    assert!(
        matches!(&r, Err(ClientError::Remote { code, .. }) if code == "models_failed"),
        "{r:?}"
    );
    std::fs::remove_file(tmp.path().join("exit")).unwrap();
    assert_eq!(client.models(cwd).await.unwrap().len(), 4);
    client.shutdown().await;
    fx.finish().await;
}

#[tokio::test]
async fn models_with_a_missing_pi_program_is_an_error() {
    let fx = Fixture::with(|c| c.pi_bin = "/nonexistent/pi".into()).await;
    let (client, _rx) = fx.client().await;
    let r = client.models(fx.ws().display().to_string()).await;
    assert!(
        matches!(&r, Err(ClientError::Remote { code, .. }) if code == "models_failed"),
        "{r:?}"
    );
    client.shutdown().await;
    fx.finish().await;
}

fn event_epochs(events: &[ClientEvent]) -> Vec<Option<String>> {
    events
        .iter()
        .filter_map(|e| match e {
            ClientEvent::SessionEvent { epoch, .. } => Some(epoch.clone()),
            _ => None,
        })
        .collect()
}

/// A session keeps its epoch for its whole life in the runner, also across a process stop.
/// `remove_session` ends the life. A new session with the same ID has a new epoch and `seq` 1.
#[tokio::test]
async fn epoch_lives_with_the_session_entry_and_changes_after_remove() {
    let fx = Fixture::new().await;
    let (client, mut rx) = fx.client().await;
    let sid = SessionId::new();
    let started = client
        .start_session(
            sid,
            StartSession {
                cwd: fx.dir.path().display().to_string(),
                ..StartSession::default()
            },
        )
        .await
        .unwrap();
    let e1 = started.epoch.clone().expect("the runner sends an epoch");
    assert!(started.last_seq.is_some());

    client.rpc(sid, prompt("hello")).await.unwrap();
    let events = until(&mut rx, is_settled).await;
    assert!(
        event_epochs(&events)
            .iter()
            .all(|e| e.as_deref() == Some(e1.as_str()))
    );
    let last = *seqs(&events).last().unwrap();

    // A process stop and a restart keep the epoch and the numbers.
    client.stop_session(sid).await.unwrap();
    client.rpc(sid, prompt("again")).await.unwrap();
    let events = until(&mut rx, is_settled).await;
    assert!(
        event_epochs(&events)
            .iter()
            .all(|e| e.as_deref() == Some(e1.as_str()))
    );
    assert!(*seqs(&events).first().unwrap() > last);

    // The rpc answer has the position of the stream before the command.
    let (_, mark) = client
        .rpc_marked(sid, json!({"type": "get_state"}))
        .await
        .unwrap();
    assert_eq!(mark.epoch.as_deref(), Some(e1.as_str()));
    assert!(mark.last_seq.unwrap() >= last);

    // A resync with a foreign epoch is a gap. The runner does not replay foreign numbers.
    let got = client
        .replay(sid, 1, Some("foreign".to_owned()))
        .await
        .unwrap();
    assert_eq!(got.status, ResyncStatus::Gap);
    assert!(got.events.is_empty());
    assert_eq!(got.epoch.as_deref(), Some(e1.as_str()));
    // The right epoch replays.
    let got = client.replay(sid, 1, Some(e1.clone())).await.unwrap();
    assert_eq!(got.status, ResyncStatus::Replayed);

    // Remove: the runner forgets the session. A second remove is not an error.
    client.remove_session(sid).await.unwrap();
    client.remove_session(sid).await.unwrap();
    client.remove_session(SessionId::new()).await.unwrap();
    assert_eq!(client.last_seq(sid), None);
    let err = client.replay(sid, 0, None).await.unwrap_err();
    assert!(matches!(err, ClientError::Remote { ref code, .. } if code == "unknown_session"));
    assert!(
        !fx.daemon
            .supervisor()
            .session_ids()
            .contains(&sid.to_string())
    );

    // The same ID again is a new entry with a new epoch, and `seq` starts at 1.
    let started = client
        .start_session(
            sid,
            StartSession {
                cwd: fx.dir.path().display().to_string(),
                ..StartSession::default()
            },
        )
        .await
        .unwrap();
    let e2 = started.epoch.expect("epoch");
    assert_ne!(e1, e2);
    client.rpc(sid, prompt("new")).await.unwrap();
    let events = until(&mut rx, is_settled).await;
    assert_eq!(*seqs(&events).first().unwrap(), 1);
    assert!(
        event_epochs(&events)
            .iter()
            .all(|e| e.as_deref() == Some(e2.as_str()))
    );
    assert_eq!(client.tracked_epoch(sid).as_deref(), Some(e2.as_str()));
    client.shutdown().await;
    fx.finish().await;
}

#[tokio::test]
async fn list_branches_of_a_project_with_a_filter() {
    let fx = Fixture::new().await;
    let (client, _rx) = fx.client().await;
    let source = source_repo(fx.dir.path());
    git(&source, &["branch", "feature/login"]);
    git(&source, &["branch", "bugfix/crash"]);
    let repo_path = source.display().to_string();
    let list = |query: Option<&str>, limit: u32| {
        let op = GitOp::ListBranches {
            repo_path: repo_path.clone(),
            query: query.map(str::to_owned),
            limit,
        };
        let client = client.clone();
        async move {
            match client.git(op).await.unwrap() {
                GitResult::Branches { items } => {
                    items.into_iter().map(|b| b.name).collect::<Vec<_>>()
                }
                other => panic!("{other:?}"),
            }
        }
    };
    assert_eq!(
        list(None, 50).await,
        ["bugfix/crash", "feature/login", "main"]
    );
    assert_eq!(list(Some("LOG"), 50).await, ["feature/login"]);
    assert_eq!(list(None, 2).await.len(), 2);
    assert!(list(Some("nope"), 50).await.is_empty());
    let r = client
        .git(GitOp::ListBranches {
            repo_path: "relative".into(),
            query: None,
            limit: 5,
        })
        .await;
    assert!(
        matches!(r, Err(ClientError::Remote { ref code, .. }) if code == "invalid_input"),
        "{r:?}"
    );
}

#[tokio::test]
async fn an_uploaded_file_lands_outside_the_worktrees_and_a_bad_name_is_refused() {
    use perry_protocol::runner::AttachmentOp;
    let fx = Fixture::new().await;
    let (client, _rx) = fx.client().await;
    let id = "0190f4c0-7a6b-7c3d-8e2f-123456789abc";
    let put = |name: &str, offset: u64, data: &str, last: bool| AttachmentOp::Put {
        attachment_id: id.to_owned(),
        name: name.to_owned(),
        offset,
        // "hello" in two chunks.
        data: data.to_owned(),
        last,
    };
    client
        .attachment(put("a.txt", 0, "aGVs", false))
        .await
        .unwrap();
    client
        .attachment(put("a.txt", 3, "bG8=", true))
        .await
        .unwrap();
    let file = fx.ws().join(".perry/attachments").join(id).join("a.txt");
    assert_eq!(std::fs::read_to_string(&file).unwrap(), "hello");
    let r = client.attachment(put("../x", 0, "", true)).await;
    assert!(
        matches!(r, Err(ClientError::Remote { ref code, .. }) if code == "invalid_name"),
        "{r:?}"
    );
    client
        .attachment(AttachmentOp::Remove {
            attachment_id: id.to_owned(),
        })
        .await
        .unwrap();
    assert!(!file.exists());
}

#[tokio::test]
async fn checkout_a_fixed_branch_from_a_bare_origin() {
    let fx = Fixture::new().await;
    let (client, _rx) = fx.client().await;
    let source = source_repo(fx.dir.path());
    let bare = fx.dir.path().join("origin.git");
    git(
        fx.dir.path(),
        &[
            "clone",
            "-q",
            "--bare",
            source.to_str().unwrap(),
            bare.to_str().unwrap(),
        ],
    );
    let project = fx.ws().join("projects/app");
    client
        .git(GitOp::Clone {
            url: bare.display().to_string(),
            path: project.display().to_string(),
            branch: None,
        })
        .await
        .unwrap();
    // A branch that someone pushes to the origin after the clone.
    git(&source, &["checkout", "-q", "-b", "release"]);
    std::fs::write(source.join("r.txt"), "r\n").unwrap();
    git(&source, &["add", "."]);
    git(&source, &["commit", "-q", "-m", "release"]);
    git(&source, &["push", "-q", bare.to_str().unwrap(), "release"]);

    let op = |branch: &str| GitOp::Checkout {
        repo_path: project.display().to_string(),
        branch: branch.to_owned(),
    };
    let r = client.git(op("release")).await.unwrap();
    assert!(
        matches!(r, GitResult::Checkout { ref commit } if commit.len() == 40),
        "{r:?}"
    );
    assert!(project.join("r.txt").exists());
    // A repeated call is safe. A changed tracked file blocks a change of the branch.
    client.git(op("release")).await.unwrap();
    std::fs::write(project.join("a.txt"), "dirty\n").unwrap();
    let r = client.git(op("main")).await;
    assert!(
        matches!(r, Err(ClientError::Remote { ref code, .. }) if code == "dirty_tree"),
        "{r:?}"
    );
    git(&project, &["checkout", "--", "a.txt"]);
    client.git(op("main")).await.unwrap();
    assert!(!project.join("r.txt").exists());
    let r = client.git(op("missing")).await;
    assert!(
        matches!(r, Err(ClientError::Remote { ref code, .. }) if code == "branch_missing"),
        "{r:?}"
    );
    let r = client
        .git(GitOp::Checkout {
            repo_path: "relative".into(),
            branch: "main".into(),
        })
        .await;
    assert!(matches!(r, Err(ClientError::Remote { ref code, .. }) if code == "invalid_input"));
    client.shutdown().await;
    fx.finish().await;
}

/// A pi program that runs the fake pi and logs each start to `starts.log`.
fn logging_pi(dir: &Path) -> PathBuf {
    use std::os::unix::fs::PermissionsExt;
    let script = dir.join("logging-pi.sh");
    let body = format!(
        "#!/bin/sh\nexport FAKE_PI_LOG='{log}'\nexec '{pi}' \"$@\"\n",
        log = dir.join("starts.log").display(),
        pi = fake_pi().display(),
    );
    std::fs::write(&script, body).unwrap();
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
    script
}

fn pi_starts(dir: &Path) -> Vec<Vec<String>> {
    std::fs::read_to_string(dir.join("starts.log"))
        .unwrap_or_default()
        .lines()
        .map(|l| {
            let v: Value = serde_json::from_str(l).unwrap();
            v["args"]
                .as_array()
                .unwrap()
                .iter()
                .map(|a| a.as_str().unwrap().to_owned())
                .collect()
        })
        .collect()
}

fn has_pair(args: &[String], flag: &str, value: &str) -> bool {
    args.windows(2).any(|w| w[0] == flag && w[1] == value)
}

#[tokio::test]
async fn a_new_key_restarts_the_idle_pi_before_the_next_prompt() {
    let tmp = TempDir::new().unwrap();
    let pi = logging_pi(tmp.path());
    let fx = Fixture::with(move |c| c.pi_bin = pi).await;
    let (client, _rx) = fx.client().await;
    let sid = SessionId::new();
    client
        .start_session(
            sid,
            StartSession {
                cwd: fx.ws().display().to_string(),
                ..StartSession::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(pi_starts(tmp.path()).len(), 1);
    // A sync that changes no startup file (a context file only) does not restart pi.
    client
        .sync_config(
            vec![layer(ConfigScope::Global, "AGENTS.md", Some("# g"))],
            Default::default(),
            None,
        )
        .await
        .unwrap();
    client.rpc(sid, json!({"type": "get_state"})).await.unwrap();
    assert_eq!(pi_starts(tmp.path()).len(), 1);
    // A new key changes `auth.json`: the idle process restarts before the next command.
    let keys = perry_protocol::runner::RunnerSecrets {
        provider_keys: [("inst".to_owned(), "k".to_owned())].into(),
        git_credentials: Vec::new(),
    };
    client
        .sync_config(
            vec![layer(ConfigScope::Global, "AGENTS.md", Some("# g"))],
            keys.clone(),
            None,
        )
        .await
        .unwrap();
    client.rpc(sid, json!({"type": "get_state"})).await.unwrap();
    assert_eq!(pi_starts(tmp.path()).len(), 2);
    // The same push again changes nothing.
    client
        .sync_config(
            vec![layer(ConfigScope::Global, "AGENTS.md", Some("# g"))],
            keys,
            None,
        )
        .await
        .unwrap();
    client.rpc(sid, json!({"type": "get_state"})).await.unwrap();
    assert_eq!(pi_starts(tmp.path()).len(), 2);
    // A change of `models.json` restarts it too.
    client
        .write_layers(vec![layer(
            ConfigScope::Global,
            "models.json",
            Some(r#"{"providers": {"inst": {}}}"#),
        )])
        .await
        .unwrap();
    client.rpc(sid, json!({"type": "get_state"})).await.unwrap();
    assert_eq!(pi_starts(tmp.path()).len(), 3);
    // So does a change of `perry-providers.json` (the extension reads it at start, WI-141).
    client
        .write_layers(vec![layer(
            ConfigScope::Global,
            "perry-providers.json",
            Some(r#"{"providers": {"disc": {"baseUrl": "http://llm.example.org/v1"}}}"#),
        )])
        .await
        .unwrap();
    client.rpc(sid, json!({"type": "get_state"})).await.unwrap();
    assert_eq!(pi_starts(tmp.path()).len(), 4);
    client.shutdown().await;
    fx.finish().await;
}

#[tokio::test]
async fn fork_start_makes_a_new_file_and_resumes_it_later() {
    let tmp = TempDir::new().unwrap();
    let pi = logging_pi(tmp.path());
    let fx = Fixture::with(move |c| c.pi_bin = pi).await;
    let (client, _rx) = fx.client().await;
    let cwd = fx.ws().display().to_string();

    // The parent has a file with content.
    let parent = SessionId::new();
    let started = client
        .start_session(
            parent,
            StartSession {
                cwd: cwd.clone(),
                ..StartSession::default()
            },
        )
        .await
        .unwrap();
    let parent_file = started.pi_session_file.unwrap();
    std::fs::write(&parent_file, "parent-line\n").unwrap();

    // The first start of a side chat forks the file with the Perry session id as the pi id.
    let child = SessionId::new();
    let fork = StartSession {
        cwd: cwd.clone(),
        fork_from: Some(parent_file.clone()),
        delegate: true,
        ..StartSession::default()
    };
    let first = client.start_session(child, fork.clone()).await.unwrap();
    assert_eq!(
        first.pi_session_id.as_deref(),
        Some(child.to_string().as_str())
    );
    let child_file = first.pi_session_file.clone().unwrap();
    assert!(
        child_file.ends_with(&format!("_{child}.jsonl")),
        "{child_file}"
    );
    assert_ne!(child_file, parent_file);
    assert_eq!(
        std::fs::read_to_string(&child_file).unwrap(),
        "parent-line\n"
    );
    let starts = pi_starts(tmp.path());
    assert_eq!(starts.len(), 2);
    let args = &starts[1];
    assert!(has_pair(args, "--fork", &parent_file), "{args:?}");
    assert!(
        has_pair(args, "--session-id", &child.to_string()),
        "{args:?}"
    );
    assert!(!args.iter().any(|a| a == "--session"), "{args:?}");

    // A start of a session that the runner still knows does not fork again.
    let again = client.start_session(child, fork.clone()).await.unwrap();
    assert_eq!(again.pi_session_file.as_deref(), Some(child_file.as_str()));
    assert_eq!(pi_starts(tmp.path()).len(), 2);

    // The retry after a partial failure: the runner forgot the session (or restarted), but
    // the file exists. The runner resumes the file and does not fork again.
    client.remove_session(child).await.unwrap();
    std::fs::write(&child_file, "parent-line\nchild-line\n").unwrap();
    let retry = client.start_session(child, fork).await.unwrap();
    assert_eq!(retry.pi_session_file.as_deref(), Some(child_file.as_str()));
    let starts = pi_starts(tmp.path());
    assert_eq!(starts.len(), 3);
    assert!(
        has_pair(&starts[2], "--session", &child_file),
        "{:?}",
        starts[2]
    );
    assert!(!starts[2].iter().any(|a| a == "--fork"), "{:?}", starts[2]);
    assert_eq!(
        std::fs::read_to_string(&child_file).unwrap(),
        "parent-line\nchild-line\n"
    );

    // The later start with the stored file resumes it.
    client.remove_session(child).await.unwrap();
    client
        .start_session(
            child,
            StartSession {
                cwd,
                pi_session_file: Some(child_file.clone()),
                fork_from: Some(parent_file),
                ..StartSession::default()
            },
        )
        .await
        .unwrap();
    let starts = pi_starts(tmp.path());
    assert!(
        has_pair(&starts[3], "--session", &child_file),
        "{:?}",
        starts[3]
    );
    assert!(!starts[3].iter().any(|a| a == "--fork"), "{:?}", starts[3]);
    client.shutdown().await;
    fx.finish().await;
}

#[tokio::test]
async fn fork_start_of_an_empty_parent_starts_a_new_session() {
    let tmp = TempDir::new().unwrap();
    let pi = logging_pi(tmp.path());
    let fx = Fixture::with(move |c| c.pi_bin = pi).await;
    let (client, _rx) = fx.client().await;
    let child = SessionId::new();
    // The parent file does not exist: pi has not written it yet.
    let missing = fx.ws().join("sessions").join("2026_missing.jsonl");
    let started = client
        .start_session(
            child,
            StartSession {
                cwd: fx.ws().display().to_string(),
                fork_from: Some(missing.display().to_string()),
                ..StartSession::default()
            },
        )
        .await
        .unwrap();
    let file = started.pi_session_file.unwrap();
    assert!(file.ends_with(&format!("_{child}.jsonl")), "{file}");
    let starts = pi_starts(tmp.path());
    assert!(
        has_pair(&starts[0], "--session-id", &child.to_string()),
        "{:?}",
        starts[0]
    );
    assert!(!starts[0].iter().any(|a| a == "--fork"), "{:?}", starts[0]);
    client.shutdown().await;
    fx.finish().await;
}

#[tokio::test]
async fn fork_start_rejects_a_parent_file_outside_the_session_dir() {
    let fx = Fixture::new().await;
    let (client, _rx) = fx.client().await;
    let sessions = fx.ws().join("sessions");
    std::fs::create_dir_all(&sessions).unwrap();
    std::fs::write(fx.ws().join("secret.jsonl"), "x").unwrap();
    std::os::unix::fs::symlink(fx.ws().join("secret.jsonl"), sessions.join("link.jsonl")).unwrap();
    let outside = [
        "/etc/passwd".to_owned(),
        sessions.join("../secret.jsonl").display().to_string(),
        sessions.join("link.jsonl").display().to_string(),
    ];
    for path in outside {
        let err = client
            .start_session(
                SessionId::new(),
                StartSession {
                    cwd: fx.ws().display().to_string(),
                    fork_from: Some(path.clone()),
                    ..StartSession::default()
                },
            )
            .await
            .unwrap_err();
        assert!(
            matches!(&err, perry_runner::client::ClientError::Remote { code, .. } if code == "invalid_input"),
            "{path}: {err:?}"
        );
    }
    client.shutdown().await;
    fx.finish().await;
}

/// Make a fake pi package: `<pkg>/schemas/*.json`, `<pkg>/package.json` and
/// `<pkg>/dist/cli.js`. The program is a symbolic link `<tmp>/bin/pi` to `cli.js`, like an npm
/// global install. The program starts no process in these tests.
fn fake_pi_package(tmp: &Path, version: Option<&str>, models: bool) -> PathBuf {
    let pkg = tmp.join("lib/node_modules/@earendil-works/pi-coding-agent");
    std::fs::create_dir_all(pkg.join("schemas")).unwrap();
    std::fs::create_dir_all(pkg.join("dist")).unwrap();
    std::fs::write(
        pkg.join("schemas/settings.schema.json"),
        r#"{"type": "object", "properties": {"defaultModel": {"type": "string"}}}"#,
    )
    .unwrap();
    if models {
        std::fs::write(
            pkg.join("schemas/models.schema.json"),
            r#"{"title": "models"}"#,
        )
        .unwrap();
    }
    if let Some(v) = version {
        std::fs::write(pkg.join("package.json"), format!(r#"{{"version": "{v}"}}"#)).unwrap();
    }
    std::fs::write(pkg.join("dist/cli.js"), "#!/bin/sh\nexit 1\n").unwrap();
    std::fs::create_dir_all(tmp.join("bin")).unwrap();
    let link = tmp.join("bin/pi");
    std::os::unix::fs::symlink(pkg.join("dist/cli.js"), &link).unwrap();
    link
}

#[tokio::test]
async fn pi_schemas_are_read_from_the_package_files() {
    let tmp = TempDir::new().unwrap();
    let pi = fake_pi_package(tmp.path(), Some("9.8.7"), true);
    let fx = Fixture::with(move |c| c.pi_bin = pi).await;
    let (client, _rx) = fx.client().await;
    let got = client.pi_schemas().await.unwrap();
    assert_eq!(got.pi_version, "9.8.7");
    assert_eq!(got.settings["properties"]["defaultModel"]["type"], "string");
    assert_eq!(got.models, Some(json!({"title": "models"})));
    client.shutdown().await;
    fx.finish().await;
}

#[tokio::test]
async fn pi_schemas_without_version_or_models_schema() {
    let tmp = TempDir::new().unwrap();
    let pi = fake_pi_package(tmp.path(), None, false);
    let fx = Fixture::with(move |c| c.pi_bin = pi).await;
    let (client, _rx) = fx.client().await;
    let got = client.pi_schemas().await.unwrap();
    assert_eq!(got.pi_version, "unknown");
    assert!(got.models.is_none());
    client.shutdown().await;
    fx.finish().await;
}

#[tokio::test]
async fn pi_schemas_errors_for_a_missing_or_broken_package() {
    // No package files: the program is the fake pi script.
    let fx = Fixture::new().await;
    let (client, _rx) = fx.client().await;
    let err = client.pi_schemas().await.unwrap_err().to_string();
    assert!(err.contains("pi_schemas_failed"), "{err}");
    assert!(!err.contains("fake_pi"), "{err}");
    client.shutdown().await;
    fx.finish().await;
    // A settings schema that is not JSON.
    let tmp = TempDir::new().unwrap();
    let pi = fake_pi_package(tmp.path(), Some("1.0.0"), false);
    std::fs::write(
        tmp.path()
            .join("lib/node_modules/@earendil-works/pi-coding-agent/schemas/settings.schema.json"),
        "{",
    )
    .unwrap();
    let fx = Fixture::with(move |c| c.pi_bin = pi).await;
    let (client, _rx) = fx.client().await;
    let err = client.pi_schemas().await.unwrap_err().to_string();
    assert!(err.contains("not valid JSON"), "{err}");
    // The error text has no path of the runner.
    assert!(!err.contains("node_modules"), "{err}");
    client.shutdown().await;
    fx.finish().await;
}

/// Start a session whose fake pi answers `get_entries` from its file, and fill the file with
/// `count` entries of `size` bytes each (WI-136). The data is made here; no fixture.
async fn session_with_big_file(
    client: &RunnerClient,
    cwd: &Path,
    count: usize,
    size: usize,
) -> SessionId {
    let sid = SessionId::new();
    let started = client
        .start_session(
            sid,
            StartSession {
                cwd: cwd.display().to_string(),
                env: [("FAKE_PI_REAL_ENTRIES".to_owned(), "1".to_owned())].into(),
                ..StartSession::default()
            },
        )
        .await
        .unwrap();
    let file = started.pi_session_file.unwrap();
    let text = "x".repeat(size);
    let mut content = std::fs::read_to_string(&file).unwrap_or_default();
    for i in 0..count {
        content.push_str(&format!(
            "{}\n",
            json!({"type": "message", "id": format!("e{i}"), "text": text})
        ));
    }
    std::fs::write(&file, content).unwrap();
    sid
}

#[tokio::test]
async fn a_large_history_loads_in_pages() {
    let fx = Fixture::new().await;
    let (client, _rx) = fx.client().await;
    // 40 entries of 512 KiB: 20 MiB, more than the frame limit of the link.
    let sid = session_with_big_file(&client, fx.dir.path(), 40, 512 * 1024).await;
    let page_bytes = 4 << 20;
    let mut ids: Vec<String> = Vec::new();
    let mut before: Option<String> = None;
    let mut pages = 0;
    loop {
        let mut command = json!({"type": "get_entries", "perry_page_bytes": page_bytes});
        if let Some(before) = &before {
            command["before"] = json!(before);
        }
        let response = client.rpc(sid, command).await.unwrap();
        assert_eq!(response["success"], true, "{response}");
        assert_eq!(response["data"]["paged"], true);
        assert!(response.to_string().len() < page_bytes + 4096);
        let mut page: Vec<String> = response["data"]["entries"]
            .as_array()
            .unwrap()
            .iter()
            .map(|e| e["id"].as_str().unwrap().to_owned())
            .collect();
        page.extend(ids);
        ids = page;
        pages += 1;
        match response["data"]["next_before"].as_str() {
            Some(id) => before = Some(id.to_owned()),
            None => break,
        }
    }
    assert!(pages >= 5, "pages: {pages}");
    let all: Vec<String> = (0..40).map(|i| format!("e{i}")).collect();
    assert_eq!(ids, all);
    // An unknown id is an error of pi style, not a closed link.
    let bad = client
        .rpc(
            sid,
            json!({"type": "get_entries", "perry_page_bytes": page_bytes, "before": "nope"}),
        )
        .await
        .unwrap();
    assert_eq!(bad["success"], false);
    client.shutdown().await;
    fx.finish().await;
}

/// The runner asks pi once for the pages of one read (WI-137). The test removes the entries
/// of the file after the first page: the older pages still come, so they come from the cache.
#[tokio::test]
async fn the_older_pages_come_from_the_cache_of_the_first_page() {
    let fx = Fixture::new().await;
    let (client, _rx) = fx.client().await;
    let sid = SessionId::new();
    let started = client
        .start_session(
            sid,
            StartSession {
                cwd: fx.dir.path().display().to_string(),
                env: [("FAKE_PI_REAL_ENTRIES".to_owned(), "1".to_owned())].into(),
                ..StartSession::default()
            },
        )
        .await
        .unwrap();
    let file = started.pi_session_file.unwrap();
    let original = std::fs::read_to_string(&file).unwrap_or_default();
    let mut content = original.clone();
    for i in 0..30 {
        content.push_str(&format!(
            "{}\n",
            json!({"type": "message", "id": format!("e{i}"), "text": "x".repeat(1000)})
        ));
    }
    std::fs::write(&file, &content).unwrap();
    let page = |before: Option<&str>| {
        let mut command = json!({"type": "get_entries", "perry_page_bytes": 10_000});
        if let Some(before) = before {
            command["before"] = json!(before);
        }
        client.rpc(sid, command)
    };
    let first = page(None).await.unwrap();
    assert_eq!(first["data"]["paged"], true, "{first}");
    let next = first["data"]["next_before"].as_str().unwrap().to_owned();
    // Pi has no entries now. A read of pi would find no `next` entry.
    std::fs::write(&file, &original).unwrap();
    let second = page(Some(&next)).await.unwrap();
    assert_eq!(second["success"], true, "{second}");
    let ids: Vec<&str> = second["data"]["entries"]
        .as_array()
        .unwrap()
        .iter()
        .map(|e| e["id"].as_str().unwrap())
        .collect();
    assert!(!ids.is_empty());
    // A read command keeps the cache.
    client.rpc(sid, json!({"type": "get_state"})).await.unwrap();
    let again = page(Some(&next)).await.unwrap();
    assert_eq!(again["success"], true, "{again}");
    // A command that can change the history drops it: pi answers, and the id is gone.
    let _ = client
        .rpc(sid, json!({"type": "set_thinking_level", "level": "low"}))
        .await;
    let gone = page(Some(&next)).await.unwrap();
    assert_eq!(gone["success"], false, "{gone}");
    // A first page asks pi again.
    let fresh = page(None).await.unwrap();
    assert_eq!(fresh["data"]["entries"].as_array().unwrap().len(), 0);
    client.shutdown().await;
    fx.finish().await;
}

#[tokio::test]
async fn a_too_large_answer_is_refused_and_the_link_stays() {
    let fx = Fixture::new().await;
    let (client, mut rx) = fx.client().await;
    let sid = session_with_big_file(&client, fx.dir.path(), 40, 512 * 1024).await;
    // The old way: all entries in one answer. It is larger than the limit of the link.
    let err = client
        .rpc(sid, json!({"type": "get_entries"}))
        .await
        .unwrap_err();
    assert!(
        matches!(&err, perry_runner::client::ClientError::Remote { code, .. } if code == "message_too_large"),
        "{err:?}"
    );
    // The link is still open: the same client works, and no disconnect event came.
    let state = client.rpc(sid, json!({"type": "get_state"})).await.unwrap();
    assert_eq!(state["success"], true);
    while let Ok(event) = rx.try_recv() {
        assert!(
            !matches!(event, ClientEvent::Disconnected),
            "the link closed"
        );
    }
    client.shutdown().await;
    fx.finish().await;
}

/// An event over the limit of a message does not close the link, and a reconnect with a replay
/// does not loop on it (WI-136). The event is replaced with a small one with the same `seq`.
#[tokio::test]
async fn a_too_large_event_is_replaced_and_a_replay_does_not_close_the_link() {
    let fx = Fixture::new().await;
    let (first, mut first_rx) = RunnerClient::connect(fx.client_config()).await.unwrap();
    assert!(matches!(
        next(&mut first_rx).await,
        ClientEvent::Connected { .. }
    ));
    let sid = start(&first, fx.dir.path()).await;
    // The first client goes away before the big event. A client that reconnects during the
    // turn would replace the raw connection below and cut its events (a flaky failure).
    first.shutdown().await;
    let mut other = raw(&fx).await;
    raw_send(
        &mut other,
        ServerToRunner::Rpc {
            id: RequestId(1),
            session_id: sid,
            command: prompt("bigevent"),
        },
    )
    .await;
    let mut live = Vec::new();
    loop {
        if let RunnerToServer::SessionEvent { seq, event, .. } = raw_next(&mut other).await {
            live.push((seq, event["type"].as_str().unwrap_or_default().to_owned()));
            if event["type"] == "agent_settled" {
                break;
            }
        }
    }
    assert_eq!(
        live.iter()
            .filter(|(_, t)| t == "perry_event_too_large")
            .count(),
        1,
        "{live:?}"
    );
    drop(other);

    // A client connects after the turn and replays the events. The big event comes as the
    // small one.
    let (client, mut rx) = RunnerClient::connect(fx.client_config()).await.unwrap();
    assert!(matches!(next(&mut rx).await, ClientEvent::Connected { .. }));
    client.resync(sid, 0).await.unwrap();
    let replay = until(&mut rx, is_settled).await;
    let replaced = replay
        .iter()
        .filter(|e| event_type(e) == Some("perry_event_too_large"))
        .count();
    assert_eq!(replaced, 1);
    // The replay did not close the link again.
    client.ping().await.unwrap();
    while let Ok(event) = rx.try_recv() {
        assert!(
            !matches!(event, ClientEvent::Disconnected),
            "the link closed"
        );
    }
    client.shutdown().await;
    fx.finish().await;
}

/// A runner from before WI-136 can send an answer over 16 MiB. The client reads it and the link
/// stays open (the default limit of the library would close it).
#[tokio::test]
async fn the_client_reads_a_large_answer_of_an_old_runner() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("ws://{}", listener.local_addr().unwrap());
    let sid = SessionId::new();
    let old_runner = tokio::spawn(async move {
        let (stream, _) = listener.accept().await.unwrap();
        let mut ws = tokio_tungstenite::accept_async(stream).await.unwrap();
        let send = |msg: RunnerToServer| Message::text(serde_json::to_string(&msg).unwrap());
        loop {
            let Some(Ok(Message::Text(text))) = ws.next().await else {
                return;
            };
            match serde_json::from_str::<ServerToRunner>(text.as_str()).unwrap() {
                ServerToRunner::Hello { .. } => {
                    ws.send(send(RunnerToServer::HelloAck {
                        runner_version: "0.0.1".into(),
                        protocol: RUNNER_PROTOCOL_VERSION,
                        boot_id: None,
                        build: None,
                    }))
                    .await
                    .unwrap();
                }
                ServerToRunner::Rpc { id, session_id, .. } => {
                    let big = "x".repeat(20 * 1024 * 1024);
                    ws.send(send(RunnerToServer::RpcResult {
                        id,
                        session_id,
                        response: json!({"success": true, "data": {"entries": [big]}}),
                        epoch: None,
                        last_seq: None,
                        queue: None,
                    }))
                    .await
                    .unwrap();
                }
                ServerToRunner::Ping { id } => {
                    ws.send(send(RunnerToServer::Pong { id })).await.unwrap();
                }
                _ => {}
            }
        }
    });
    let mut config = ClientConfig::new(url, TOKEN);
    config.connect_timeout = Duration::from_secs(5);
    let (client, mut rx) = RunnerClient::connect(config).await.unwrap();
    assert!(matches!(next(&mut rx).await, ClientEvent::Connected { .. }));
    let response = client
        .rpc(sid, json!({"type": "get_entries"}))
        .await
        .unwrap();
    assert_eq!(
        response["data"]["entries"][0].as_str().unwrap().len(),
        20 * 1024 * 1024
    );
    client.ping().await.unwrap();
    client.shutdown().await;
    old_runner.abort();
}

/// The `env` of each start in `starts.log` (see `FAKE_PI_ENV_NAMES` of the fake pi).
fn pi_start_envs(dir: &Path) -> Vec<Value> {
    std::fs::read_to_string(dir.join("starts.log"))
        .unwrap_or_default()
        .lines()
        .map(|l| serde_json::from_str::<Value>(l).unwrap()["env"].clone())
        .collect()
}

fn env_push(pairs: &[(&str, &str)]) -> Option<std::collections::BTreeMap<String, String>> {
    Some(
        pairs
            .iter()
            .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
            .collect(),
    )
}

#[tokio::test]
async fn the_environment_settings_reach_new_pi_processes_and_a_change_restarts_idle_ones() {
    let tmp = TempDir::new().unwrap();
    // The logging script lists the variables for the fake pi.
    let pi = logging_pi(tmp.path());
    let script = std::fs::read_to_string(&pi).unwrap().replace(
        "exec ",
        "export FAKE_PI_ENV_NAMES='XDG_CACHE_HOME,PERRY_CACHE_DIR,MY_TOOL,MY_LITERAL,MY_UNKNOWN,PI_OFFLINE,PERRY_FOO'\nexec ",
    );
    std::fs::write(&pi, script).unwrap();
    let fx = Fixture::with(move |c| c.pi_bin = pi).await;
    let (client, _rx) = fx.client().await;
    let cache = fx.ws().join("cache").display().to_string();
    let sid = SessionId::new();
    let first = [
        ("XDG_CACHE_HOME", "${PERRY_CACHE_DIR}/xdg"),
        ("MY_TOOL", "${PERRY_CACHE_DIR}/tool"),
        ("MY_LITERAL", "$${PERRY_CACHE_DIR}"),
        ("MY_UNKNOWN", "a${PERRY_TEST_SURELY_UNSET_NAME}b"),
        // A wrong push cannot change the names that Perry owns.
        ("PI_OFFLINE", "0"),
        ("PERRY_FOO", "x"),
    ];
    client
        .sync_config(Vec::new(), Default::default(), env_push(&first))
        .await
        .unwrap();
    client
        .start_session(
            sid,
            StartSession {
                cwd: fx.ws().display().to_string(),
                ..StartSession::default()
            },
        )
        .await
        .unwrap();
    let envs = pi_start_envs(tmp.path());
    assert_eq!(envs.len(), 1);
    assert_eq!(envs[0]["PERRY_CACHE_DIR"], cache);
    assert_eq!(envs[0]["XDG_CACHE_HOME"], format!("{cache}/xdg"));
    assert_eq!(envs[0]["MY_TOOL"], format!("{cache}/tool"));
    assert_eq!(envs[0]["MY_LITERAL"], "${PERRY_CACHE_DIR}");
    assert_eq!(envs[0]["MY_UNKNOWN"], "ab");
    assert_eq!(envs[0]["PI_OFFLINE"], Value::Null);
    assert_eq!(envs[0]["PERRY_FOO"], Value::Null);
    assert!(std::path::Path::new(&cache).is_dir());

    // The same push changes nothing. `None` (an old server) changes nothing.
    client
        .sync_config(Vec::new(), Default::default(), env_push(&first))
        .await
        .unwrap();
    client
        .sync_config(Vec::new(), Default::default(), None)
        .await
        .unwrap();
    client.rpc(sid, json!({"type": "get_state"})).await.unwrap();
    assert_eq!(pi_start_envs(tmp.path()).len(), 1);

    // A new value restarts the idle process before the next command. It has the new value.
    client
        .sync_config(
            Vec::new(),
            Default::default(),
            env_push(&[("MY_TOOL", "new")]),
        )
        .await
        .unwrap();
    client.rpc(sid, json!({"type": "get_state"})).await.unwrap();
    let envs = pi_start_envs(tmp.path());
    assert_eq!(envs.len(), 2);
    assert_eq!(envs[1]["MY_TOOL"], "new");
    // With no setting, pi gets the value of the runner process, if it has one.
    let inherited = std::env::var("XDG_CACHE_HOME").map_or(Value::Null, Value::String);
    assert_eq!(envs[1]["XDG_CACHE_HOME"], inherited);
    assert_eq!(envs[1]["PERRY_CACHE_DIR"], cache);
    client.shutdown().await;
    fx.finish().await;
}
