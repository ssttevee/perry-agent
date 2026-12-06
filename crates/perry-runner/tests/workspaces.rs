//! Tests of the loopback routes of linked workspaces (WI-143): the daemon runs in-process with
//! the fake pi. The test is the server (it starts the sessions and answers `linked_sessions`
//! and `message_session`) and the extension (it calls the routes with the token of a session).
#![cfg(feature = "client")]

use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use perry_protocol::SessionId;
use perry_protocol::runner::{
    LinkedSession, LinkedWorkspaceSessions, RunnerRequest, RunnerResponse,
    WORKSPACE_MESSAGE_COMMAND_KEY,
};
use perry_runner::client::{ClientConfig, ClientEvent, RunnerClient, StartSession};
use perry_runner::{Daemon, DaemonConfig};
use serde_json::{Value, json};
use tempfile::TempDir;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

const TOKEN: &str = "test-token-123";

fn fake_pi() -> PathBuf {
    let exe = std::env::current_exe().unwrap();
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
    daemon: Daemon,
    client: RunnerClient,
    /// What the fake server answers to the two requests.
    answer: Arc<Mutex<Option<RunnerResponse>>>,
    asked: Arc<Mutex<Vec<RunnerRequest>>>,
}

impl Fixture {
    async fn new() -> Self {
        let dir = TempDir::new().unwrap();
        let ws = dir.path().join("ws");
        std::fs::create_dir_all(ws.join("sessions")).unwrap();
        let mut config = DaemonConfig::new(TOKEN, &ws);
        config.ssh_root = dir.path().join("ssh");
        config.pi_bin = fake_pi();
        config.supervisor.stop_grace = Duration::from_secs(2);
        config.delegate_extension = Some("/opt/test/perry/index.ts".into());
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let daemon = Daemon::new(config);
        let d = daemon.clone();
        tokio::spawn(async move {
            let _ = d.serve(listener).await;
        });
        let mut c = ClientConfig::new(format!("ws://{addr}"), TOKEN);
        c.connect_timeout = Duration::from_secs(5);
        let (client, mut events) = RunnerClient::connect(c).await.unwrap();
        let answer: Arc<Mutex<Option<RunnerResponse>>> = Arc::default();
        let asked: Arc<Mutex<Vec<RunnerRequest>>> = Arc::default();
        let (reply, log, responder) = (answer.clone(), asked.clone(), client.clone());
        tokio::spawn(async move {
            while let Some(event) = events.recv().await {
                let ClientEvent::Request { rid, body } = event else {
                    continue;
                };
                if !matches!(
                    body,
                    RunnerRequest::LinkedSessions { .. }
                        | RunnerRequest::MessageSession { .. }
                        | RunnerRequest::AgentAction { .. }
                        | RunnerRequest::LoadImages { .. }
                ) {
                    continue;
                }
                log.lock().unwrap().push(body);
                let response = reply
                    .lock()
                    .unwrap()
                    .clone()
                    .unwrap_or(RunnerResponse::Error {
                        code: "internal".into(),
                        message: "down".into(),
                    });
                responder.respond(rid, response);
            }
        });
        Self {
            dir,
            daemon,
            client,
            answer,
            asked,
        }
    }

    fn log(&self) -> PathBuf {
        self.dir.path().join("pi.log")
    }

    async fn start(&self) -> (SessionId, Creds) {
        let sid = SessionId::new();
        self.client
            .start_session(
                sid,
                StartSession {
                    cwd: self.dir.path().display().to_string(),
                    env: [("FAKE_PI_LOG".to_owned(), self.log().display().to_string())].into(),
                    ..StartSession::default()
                },
            )
            .await
            .unwrap();
        let want = sid.to_string();
        for _ in 0..200 {
            if let Ok(text) = std::fs::read_to_string(self.log()) {
                let found = text
                    .lines()
                    .map(|l| serde_json::from_str::<Value>(l).unwrap())
                    .rfind(|v| v["perry"]["session"] == json!(want));
                if let Some(line) = found {
                    return (
                        sid,
                        Creds {
                            url: line["perry"]["url"].as_str().unwrap().to_owned(),
                            token: line["perry"]["token"].as_str().unwrap().to_owned(),
                        },
                    );
                }
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        panic!("no start record for {sid}");
    }

    async fn finish(self) {
        self.client.shutdown().await;
        self.daemon.shutdown().await;
    }
}

struct Creds {
    url: String,
    token: String,
}

async fn http(c: &Creds, method: &str, path: &str, body: Option<Value>) -> (u16, Value) {
    let addr = c.url.trim_start_matches("http://");
    let mut stream = tokio::net::TcpStream::connect(addr).await.unwrap();
    let body = body.map(|b| b.to_string()).unwrap_or_default();
    let head = format!(
        "{method} {path} HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\nAuthorization: Bearer {}\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
        c.token,
        body.len()
    );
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

fn listing() -> RunnerResponse {
    RunnerResponse::LinkedSessions {
        workspaces: vec![LinkedWorkspaceSessions {
            id: perry_protocol::WorkspaceId::new(),
            name: "Fabrum".into(),
            slug: "fabrum".into(),
            sessions: vec![LinkedSession {
                id: SessionId::new(),
                title: Some("Buttons".into()),
                kind: "session".into(),
                status: "idle".into(),
                last_activity_at: "2026-12-04T10:00:00.000Z".into(),
                project: Some("ui".into()),
            }],
        }],
    }
}

#[tokio::test]
async fn the_list_asks_the_server_for_the_session_of_the_token() {
    let fx = Fixture::new().await;
    let (me, c) = fx.start().await;
    *fx.answer.lock().unwrap() = Some(listing());
    let (status, body) = http(&c, "GET", "/workspaces/linked-sessions", None).await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["workspaces"][0]["slug"], "fabrum");
    assert_eq!(body["workspaces"][0]["sessions"][0]["title"], "Buttons");
    let (status, _) = http(
        &c,
        "GET",
        "/workspaces/linked-sessions?workspace=My%20Lib&limit=5",
        None,
    )
    .await;
    assert_eq!(status, 200);
    let (status, body) = http(&c, "GET", "/workspaces/linked-sessions?limit=x", None).await;
    assert_eq!(status, 400, "{body}");
    let asked = fx.asked.lock().unwrap().clone();
    assert_eq!(asked.len(), 2, "the bad limit never reaches the server");
    assert_eq!(
        asked[0],
        RunnerRequest::LinkedSessions {
            session_id: me,
            workspace: None,
            limit: None
        }
    );
    assert_eq!(
        asked[1],
        RunnerRequest::LinkedSessions {
            session_id: me,
            workspace: Some("My Lib".into()),
            limit: Some(5)
        }
    );
    fx.finish().await;
}

#[tokio::test]
async fn a_message_names_the_sender_by_the_token_and_the_body_cannot_name_one() {
    let fx = Fixture::new().await;
    let (me, c) = fx.start().await;
    let target = SessionId::new();
    *fx.answer.lock().unwrap() = Some(RunnerResponse::MessageDelivered {
        status: "running".into(),
        session: None,
    });
    let (status, body) = http(
        &c,
        "POST",
        "/workspaces/message",
        Some(json!({"session": target, "text": "please fix", "mode": "steer"})),
    )
    .await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(body, json!({"delivered": true, "status": "running"}));
    let (status, _) = http(
        &c,
        "POST",
        "/workspaces/message",
        Some(json!({"session": target, "text": "hi"})),
    )
    .await;
    assert_eq!(status, 200);
    // A sender in the body is refused. A bad mode and a bad id are bad requests too.
    for bad in [
        json!({"session": target, "text": "x", "session_id": SessionId::new()}),
        json!({"session": target, "text": "x", "mode": "now"}),
        json!({"session": "nope", "text": "x"}),
        json!({"text": "x"}),
    ] {
        let (status, body) = http(&c, "POST", "/workspaces/message", Some(bad)).await;
        assert_eq!(status, 400, "{body}");
    }
    let asked = fx.asked.lock().unwrap().clone();
    assert_eq!(asked.len(), 2);
    assert_eq!(
        asked[0],
        RunnerRequest::MessageSession {
            session_id: me,
            target_session_id: Some(target),
            text: "please fix".into(),
            mode: perry_protocol::runner::MessageMode::Steer,
            project: None,
            workspace: None,
            title: None,
        }
    );
    assert!(matches!(
        &asked[1],
        RunnerRequest::MessageSession { mode, .. } if *mode == perry_protocol::runner::MessageMode::Auto
    ));
    fx.finish().await;
}

#[tokio::test]
async fn a_message_with_a_project_starts_a_session() {
    let fx = Fixture::new().await;
    let (me, c) = fx.start().await;
    let new_session = SessionId::new();
    *fx.answer.lock().unwrap() = Some(RunnerResponse::MessageDelivered {
        status: "idle".into(),
        session: Some(new_session),
    });
    let (status, body) = http(
        &c,
        "POST",
        "/workspaces/message",
        Some(json!({"project": "ui", "workspace": "fabrum", "title": "Fix", "text": "please fix"})),
    )
    .await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(
        body,
        json!({"delivered": true, "status": "idle", "session": new_session})
    );
    // A project and a session together, an empty project and a missing target are refused.
    for bad in [
        json!({"project": "ui", "session": SessionId::new(), "text": "x"}),
        json!({"title": "t", "session": SessionId::new(), "text": "x"}),
        json!({"project": " ", "text": "x"}),
    ] {
        let (status, body) = http(&c, "POST", "/workspaces/message", Some(bad)).await;
        assert_eq!(status, 400, "{body}");
    }
    // An old server answers a start like a message, without a session. That is an error.
    *fx.answer.lock().unwrap() = Some(RunnerResponse::MessageDelivered {
        status: "idle".into(),
        session: None,
    });
    let (status, body) = http(
        &c,
        "POST",
        "/workspaces/message",
        Some(json!({"project": "ui", "text": "x"})),
    )
    .await;
    assert_eq!(status, 501, "{body}");
    assert!(
        body["message"]
            .as_str()
            .unwrap()
            .contains("Update the server")
    );
    let asked = fx.asked.lock().unwrap().clone();
    assert_eq!(
        asked[0],
        RunnerRequest::MessageSession {
            session_id: me,
            target_session_id: None,
            text: "please fix".into(),
            mode: perry_protocol::runner::MessageMode::Auto,
            project: Some("ui".into()),
            workspace: Some("fabrum".into()),
            title: Some("Fix".into()),
        }
    );
    fx.finish().await;
}

#[tokio::test]
async fn errors_of_the_server_keep_their_reason_and_a_wrong_response_fails_closed() {
    let fx = Fixture::new().await;
    let (_, c) = fx.start().await;
    let body = json!({"session": SessionId::new(), "text": "x"});
    for (code, want) in [
        ("forbidden", 403),
        ("not_found", 404),
        ("conflict", 409),
        ("invalid_request", 400),
        ("rate_limited", 429),
        ("internal", 502),
    ] {
        *fx.answer.lock().unwrap() = Some(RunnerResponse::Error {
            code: code.into(),
            message: format!("reason {code}"),
        });
        let (status, answer) = http(&c, "POST", "/workspaces/message", Some(body.clone())).await;
        assert_eq!(status, want, "{code}: {answer}");
        assert_eq!(answer["message"], format!("reason {code}"));
    }
    // A response of the wrong kind is a bad gateway for both routes.
    *fx.answer.lock().unwrap() = Some(listing());
    let (status, _) = http(&c, "POST", "/workspaces/message", Some(body)).await;
    assert_eq!(status, 502);
    *fx.answer.lock().unwrap() = Some(RunnerResponse::MessageDelivered {
        status: "idle".into(),
        session: None,
    });
    let (status, _) = http(&c, "GET", "/workspaces/linked-sessions", None).await;
    assert_eq!(status, 502);
    // No token, no answer.
    let none = Creds {
        url: c.url.clone(),
        token: "wrong".into(),
    };
    let (status, _) = http(&none, "GET", "/workspaces/linked-sessions", None).await;
    assert_eq!(status, 401);
    fx.finish().await;
}

#[tokio::test]
async fn a_workspace_message_waits_for_the_extension_and_is_read_once_by_its_session() {
    let fx = Fixture::new().await;
    let (me, c) = fx.start().await;
    let (_, other) = fx.start().await;
    let context = json!({
        "delivery_id": "d1",
        "content": "Message from session ...",
        "details": {
            "from_workspace_id": perry_protocol::WorkspaceId::new(),
            "from_workspace_name": "Perry",
            "from_session_id": SessionId::new(),
            "from_title": "Work",
            "sent_by": perry_protocol::UserId::new(),
        },
        "deliver_as": "follow_up",
    });
    let command = json!({
        "type": "prompt",
        "message": "/perry-workspace-message d1",
        WORKSPACE_MESSAGE_COMMAND_KEY: context,
    });
    fx.client.rpc(me, command).await.unwrap();
    // Another session cannot read it.
    let (status, body) = http(&other, "GET", "/context/workspace-message?id=d1", None).await;
    assert_eq!(status, 200);
    assert_eq!(body["message"], Value::Null);
    let (status, body) = http(&c, "GET", "/context/workspace-message?id=d1", None).await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(body["message"]["content"], "Message from session ...");
    assert_eq!(body["message"]["deliver_as"], "follow_up");
    assert_eq!(body["message"]["details"]["from_workspace_name"], "Perry");
    // A read takes it out.
    let (_, body) = http(&c, "GET", "/context/workspace-message?id=d1", None).await;
    assert_eq!(body["message"], Value::Null);
    // Pi never got the key: the fake pi logs the commands it gets.
    let log = std::fs::read_to_string(fx.log()).unwrap_or_default();
    assert!(!log.contains(WORKSPACE_MESSAGE_COMMAND_KEY), "{log}");
    fx.finish().await;
}

#[tokio::test]
async fn an_agent_action_names_the_session_by_the_token_and_maps_the_errors() {
    let fx = Fixture::new().await;
    let (me, c) = fx.start().await;
    *fx.answer.lock().unwrap() = Some(RunnerResponse::AgentActionResult {
        result: json!({"items": []}),
    });
    let (status, body) = http(
        &c,
        "POST",
        "/agent-actions",
        Some(json!({"tool": "perry_session", "action": "list", "args": {"limit": 3}})),
    )
    .await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(body, json!({"result": {"items": []}}));
    // `args` is optional.
    let (status, _) = http(
        &c,
        "POST",
        "/agent-actions",
        Some(json!({"tool": "perry_session", "action": "list"})),
    )
    .await;
    assert_eq!(status, 200);
    // The body cannot name the session or a confirmation. Other bad bodies fail too.
    for bad in [
        json!({"tool": "t", "action": "a", "session_id": SessionId::new()}),
        json!({"tool": "t", "action": "a", "confirmed": true}),
        json!({"tool": "t"}),
        json!({"action": "a"}),
    ] {
        let (status, body) = http(&c, "POST", "/agent-actions", Some(bad)).await;
        assert_eq!(status, 400, "{body}");
    }
    let asked = fx.asked.lock().unwrap().clone();
    assert_eq!(asked.len(), 2, "a bad body never reaches the server");
    assert_eq!(
        asked[0],
        RunnerRequest::AgentAction {
            session_id: me,
            tool: "perry_session".into(),
            action: "list".into(),
            args: json!({"limit": 3}),
        }
    );
    // The codes of the server keep their meaning on the loopback.
    for (code, want_status, want_code) in [
        ("forbidden", 403, "forbidden"),
        ("denied", 403, "denied"),
        ("timeout", 408, "confirm_timeout"),
        ("cancelled", 409, "cancelled"),
        ("not_found", 404, "not_found"),
        ("invalid_input", 400, "invalid_input"),
        ("unsupported", 501, "unsupported"),
    ] {
        *fx.answer.lock().unwrap() = Some(RunnerResponse::Error {
            code: code.into(),
            message: "no".into(),
        });
        let (status, body) = http(
            &c,
            "POST",
            "/agent-actions",
            Some(json!({"tool": "perry_session", "action": "delete"})),
        )
        .await;
        assert_eq!(status, want_status, "{code}: {body}");
        assert_eq!(body["code"], want_code);
    }
    fx.finish().await;
}

#[tokio::test]
async fn a_load_of_images_names_the_session_by_the_token_and_maps_the_errors() {
    let fx = Fixture::new().await;
    let (me, c) = fx.start().await;
    *fx.answer.lock().unwrap() = Some(RunnerResponse::ImagesLoaded {
        images: vec![perry_protocol::rest::LoadedImageInfo {
            name: "perry-server:dev-1".into(),
            id: "sha256:aa".into(),
        }],
    });
    let (status, body) = http(
        &c,
        "POST",
        "/load-images",
        Some(json!({"images": ["perry-server:dev-1"]})),
    )
    .await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(
        body,
        json!({"images": [{"name": "perry-server:dev-1", "id": "sha256:aa"}]})
    );
    // The body cannot name the session. A body without `images` fails before the server.
    for bad in [
        json!({"images": [], "session_id": SessionId::new()}),
        json!({}),
    ] {
        let (status, body) = http(&c, "POST", "/load-images", Some(bad)).await;
        assert_eq!(status, 400, "{body}");
    }
    let asked = fx.asked.lock().unwrap().clone();
    assert_eq!(asked.len(), 1);
    assert_eq!(
        asked[0],
        RunnerRequest::LoadImages {
            session_id: me,
            images: vec!["perry-server:dev-1".into()],
        }
    );
    for (code, want_status) in [
        ("forbidden", 403),
        ("invalid_request", 400),
        ("not_found", 404),
        ("conflict", 409),
        ("unavailable", 503),
        ("no_space", 507),
        ("failed", 502),
    ] {
        *fx.answer.lock().unwrap() = Some(RunnerResponse::Error {
            code: code.into(),
            message: "no".into(),
        });
        let (status, body) = http(
            &c,
            "POST",
            "/load-images",
            Some(json!({"images": ["perry-server:dev-1"]})),
        )
        .await;
        assert_eq!(status, want_status, "{code}: {body}");
    }
    fx.finish().await;
}
