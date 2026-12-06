//! Tests of the delegate service: the daemon runs in-process with the fake pi. The test plays
//! two roles. It is the server (it answers `create_delegate` through `RunnerClient`) and it is
//! the extension (it calls the loopback HTTP API with the token of a pi process).
#![cfg(feature = "client")]

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use perry_protocol::SessionId;
use perry_protocol::runner::{RunnerRequest, RunnerResponse};
use perry_runner::client::{ClientConfig, ClientEvent, RunnerClient, StartSession};
use perry_runner::{Daemon, DaemonConfig};
use serde_json::{Value, json};
use tempfile::TempDir;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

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
    daemon: Daemon,
    client: RunnerClient,
    serve: tokio::task::JoinHandle<()>,
    /// `delegate_key` to the delegate session that the fake server made.
    made: Arc<Mutex<HashMap<String, SessionId>>>,
    /// How many `create_delegate` requests the fake server saw.
    seen: Arc<Mutex<u32>>,
    /// The time that the fake server waits before it handles a request.
    delay: Arc<Mutex<Duration>>,
}

impl Fixture {
    async fn new() -> Self {
        Self::with(|_| {}, true).await
    }

    /// `answer` false: the fake server reads the requests and never answers.
    async fn with(tweak: impl FnOnce(&mut DaemonConfig), answer: bool) -> Self {
        let dir = TempDir::new().unwrap();
        let ws = dir.path().join("ws");
        std::fs::create_dir_all(&ws).unwrap();
        let mut config = DaemonConfig::new(TOKEN, &ws);
        config.ssh_root = dir.path().join("ssh");
        config.pi_bin = fake_pi();
        config.supervisor.stop_grace = Duration::from_secs(2);
        config.delegate_extension = Some("/opt/test/delegate/index.ts".into());
        config.delegates.poll_wait = Duration::from_millis(400);
        config.delegates.abort_wait = Duration::from_secs(3);
        tweak(&mut config);
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let daemon = Daemon::new(config);
        let d = daemon.clone();
        let serve = tokio::spawn(async move {
            let _ = d.serve(listener).await;
        });
        let mut c = ClientConfig::new(format!("ws://{addr}"), TOKEN);
        c.backoff_min = Duration::from_millis(50);
        c.connect_timeout = Duration::from_secs(5);
        let (client, mut events) = RunnerClient::connect(c).await.unwrap();
        let made = Arc::new(Mutex::new(HashMap::new()));
        let seen = Arc::new(Mutex::new(0));
        let delay = Arc::new(Mutex::new(Duration::ZERO));
        let fixture = Self {
            dir,
            daemon,
            client: client.clone(),
            serve,
            made: made.clone(),
            seen: seen.clone(),
            delay: delay.clone(),
        };
        let cwd = fixture.dir.path().to_path_buf();
        let log = fixture.log();
        // The fake server. Each request runs in its own task, like in the real server: the
        // handler sends `start_session` on the same connection.
        tokio::spawn(async move {
            while let Some(event) = events.recv().await {
                let ClientEvent::Request { rid, body } = event else {
                    continue;
                };
                *seen.lock().unwrap() += 1;
                if !answer {
                    continue;
                }
                let (client, made, cwd, log) =
                    (client.clone(), made.clone(), cwd.clone(), log.clone());
                let delay = *delay.lock().unwrap();
                tokio::spawn(async move {
                    tokio::time::sleep(delay).await;
                    let RunnerRequest::CreateDelegate {
                        delegate_key, task, ..
                    } = body
                    else {
                        return;
                    };
                    if let Some(existing) = made.lock().unwrap().get(&delegate_key).copied() {
                        client.respond(
                            rid,
                            RunnerResponse::DelegateCreated {
                                session_id: existing,
                            },
                        );
                        return;
                    }
                    let sid = SessionId::new();
                    client
                        .start_session(
                            sid,
                            StartSession {
                                cwd: cwd.display().to_string(),
                                env: [("FAKE_PI_LOG".to_owned(), log.display().to_string())].into(),
                                delegate: true,
                                ..StartSession::default()
                            },
                        )
                        .await
                        .unwrap();
                    client.rpc(sid, prompt(&task)).await.unwrap();
                    made.lock().unwrap().insert(delegate_key, sid);
                    client.respond(rid, RunnerResponse::DelegateCreated { session_id: sid });
                });
            }
        });
        fixture
    }

    fn log(&self) -> PathBuf {
        self.dir.path().join("pi.log")
    }

    /// Start a normal session (a parent) and return it with its extension credentials.
    async fn parent(&self) -> Parent {
        self.parent_with(BTreeEnv::new()).await
    }

    async fn parent_with(&self, mut env: BTreeEnv) -> Parent {
        let sid = SessionId::new();
        env.insert("FAKE_PI_LOG".to_owned(), self.log().display().to_string());
        self.client
            .start_session(
                sid,
                StartSession {
                    cwd: self.dir.path().display().to_string(),
                    env,
                    ..StartSession::default()
                },
            )
            .await
            .unwrap();
        let line = find_start(&self.log(), sid);
        Parent {
            sid,
            url: line["perry"]["url"].as_str().unwrap().to_owned(),
            token: line["perry"]["token"].as_str().unwrap().to_owned(),
            line,
        }
    }

    async fn finish(self) {
        self.serve.abort();
        self.client.shutdown().await;
        self.daemon.shutdown().await;
    }
}

type BTreeEnv = std::collections::BTreeMap<String, String>;

struct Parent {
    sid: SessionId,
    url: String,
    token: String,
    line: Value,
}

impl Parent {
    async fn create(&self, call: &str, task: &str) -> (u16, Value) {
        http(
            &self.url,
            "POST",
            "/delegates",
            Some(&self.token),
            Some(json!({"parent_session_id": self.sid, "tool_call_id": call, "task": task})),
        )
        .await
    }

    async fn result(&self, id: &str) -> (u16, Value) {
        http(
            &self.url,
            "GET",
            &format!("/delegates/{id}/result"),
            Some(&self.token),
            None,
        )
        .await
    }

    async fn abort(&self, id: &str) -> (u16, Value) {
        http(
            &self.url,
            "POST",
            &format!("/delegates/{id}/abort"),
            Some(&self.token),
            None,
        )
        .await
    }
}

fn prompt(text: &str) -> Value {
    json!({"type": "prompt", "message": text})
}

/// The start record of the fake pi for a session.
fn find_start(log: &Path, sid: SessionId) -> Value {
    let want = sid.to_string();
    for _ in 0..200 {
        if let Ok(text) = std::fs::read_to_string(log) {
            for line in text.lines() {
                let v: Value = serde_json::from_str(line).unwrap();
                if v["perry"]["session"] == json!(want) {
                    return v;
                }
            }
        }
        std::thread::sleep(Duration::from_millis(25));
    }
    panic!("no start record for {sid}");
}

/// One HTTP/1.1 request with `Connection: close`.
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

async fn wait_for(mut check: impl FnMut() -> bool) {
    for _ in 0..200 {
        if check() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    panic!("the condition did not become true");
}

#[tokio::test]
async fn a_pi_process_gets_the_extension_and_its_own_credentials() {
    let fx = Fixture::new().await;
    // The server cannot set the token.
    let parent = fx
        .parent_with(BTreeEnv::from([
            ("PERRY_DELEGATE_TOKEN".to_owned(), "evil".to_owned()),
            ("PERRY_DELEGATE_DEPTH".to_owned(), "5".to_owned()),
        ]))
        .await;
    let args = parent.line["args"].as_array().unwrap();
    let at = args
        .iter()
        .position(|a| a == "--extension")
        .expect("--extension");
    assert_eq!(args[at + 1], "/opt/test/delegate/index.ts");
    assert_eq!(
        parent.line["perry"]["session"],
        json!(parent.sid.to_string())
    );
    assert_eq!(parent.line["perry"]["depth"], "0");
    assert_ne!(parent.token, "evil");
    assert_eq!(parent.token.len(), 64);
    assert!(parent.url.starts_with("http://127.0.0.1:"));

    // A delegate session gets depth 1.
    let (_, made) = parent.create("c1", "quick").await;
    let id: SessionId = made["session_id"].as_str().unwrap().parse().unwrap();
    assert_eq!(find_start(&fx.log(), id)["perry"]["depth"], "1");
    fx.finish().await;
}

#[tokio::test]
async fn a_delegate_runs_and_the_parent_reads_the_result() {
    let fx = Fixture::new().await;
    let parent = fx.parent().await;
    let (status, made) = parent.create("call-1", "write a poem").await;
    assert_eq!(status, 200, "{made}");
    let id = made["session_id"].as_str().unwrap().to_owned();
    let mut last = json!(null);
    for _ in 0..40 {
        let (status, body) = parent.result(&id).await;
        assert_eq!(status, 200);
        if body["status"] != "running" {
            last = body;
            break;
        }
    }
    assert_eq!(last["status"], "done", "{last}");
    assert_eq!(last["text"], "answer to write a poem");
    assert_eq!(
        last["usage"],
        json!({"input": 3, "output": 2, "cost_usd": 0.5})
    );
    // The result stays: a second read gives the same answer at once.
    assert_eq!(parent.result(&id).await.1, last);
    fx.finish().await;
}

#[tokio::test]
async fn the_same_key_gives_the_same_delegate() {
    let fx = Fixture::new().await;
    let parent = fx.parent().await;
    let a = parent.create("same", "quick").await.1["session_id"].clone();
    let b = parent.create("same", "quick").await.1["session_id"].clone();
    assert_eq!(a, b);
    assert_eq!(fx.made.lock().unwrap().len(), 1);
    fx.finish().await;
}

#[tokio::test]
async fn an_error_stop_reason_is_a_failure() {
    let fx = Fixture::new().await;
    let parent = fx.parent().await;
    let id = parent.create("c", "fail").await.1["session_id"]
        .as_str()
        .unwrap()
        .to_owned();
    let body = loop {
        let body = parent.result(&id).await.1;
        if body["status"] != "running" {
            break body;
        }
    };
    assert_eq!(body["status"], "failed", "{body}");
    fx.finish().await;
}

#[tokio::test]
async fn a_process_that_exits_before_the_end_is_a_failure() {
    let fx = Fixture::new().await;
    let parent = fx.parent().await;
    let id = parent.create("c", "exit").await.1["session_id"]
        .as_str()
        .unwrap()
        .to_owned();
    let body = loop {
        let body = parent.result(&id).await.1;
        if body["status"] != "running" {
            break body;
        }
    };
    assert_eq!(body["status"], "failed", "{body}");
    assert_eq!(body["text"], "process exited");
    fx.finish().await;
}

#[tokio::test]
async fn abort_ends_the_first_run_as_aborted_and_the_long_poll_times_out_before() {
    let fx = Fixture::new().await;
    let parent = fx.parent().await;
    let id = parent.create("c", "long").await.1["session_id"]
        .as_str()
        .unwrap()
        .to_owned();
    // The run does not end. The long poll answers `running` after the poll time.
    let started = std::time::Instant::now();
    let (status, body) = parent.result(&id).await;
    assert_eq!((status, body["status"].as_str()), (200, Some("running")));
    assert!(started.elapsed() >= Duration::from_millis(300));
    let (status, body) = parent.abort(&id).await;
    assert_eq!(status, 200);
    assert_eq!(body["status"], "aborted", "{body}");
    assert_eq!(parent.result(&id).await.1["status"], "aborted");
    fx.finish().await;
}

#[tokio::test]
async fn a_parent_cannot_read_or_abort_the_delegate_of_another_parent() {
    let fx = Fixture::new().await;
    let (a, b) = (fx.parent().await, fx.parent().await);
    let id = a.create("c", "long").await.1["session_id"]
        .as_str()
        .unwrap()
        .to_owned();
    assert_eq!(b.result(&id).await.0, 404);
    assert_eq!(b.abort(&id).await.0, 404);
    // The delegate still runs.
    assert_eq!(a.result(&id).await.1["status"], "running");
    // No token, a wrong token and a token of a stopped process do not work.
    let none = http(
        &a.url,
        "GET",
        &format!("/delegates/{id}/result"),
        None,
        None,
    )
    .await;
    assert_eq!(none.0, 401);
    let wrong = http(
        &a.url,
        "GET",
        &format!("/delegates/{id}/result"),
        Some("nope"),
        None,
    )
    .await;
    assert_eq!(wrong.0, 401);
    // `b` cannot create in the name of `a`.
    let (status, _) = http(
        &b.url,
        "POST",
        "/delegates",
        Some(&b.token),
        Some(json!({"parent_session_id": a.sid, "tool_call_id": "x", "task": "t"})),
    )
    .await;
    assert_eq!(status, 403);
    a.abort(&id).await;
    fx.client.stop_session(b.sid).await.unwrap();
    wait_for(|| true).await;
    let (status, _) = b.result(&id).await;
    assert_eq!(status, 401, "the token of a stopped process is dropped");
    fx.finish().await;
}

#[tokio::test]
async fn a_delegate_cannot_start_a_delegate() {
    let fx = Fixture::new().await;
    let parent = fx.parent().await;
    let id: SessionId = parent.create("c", "long").await.1["session_id"]
        .as_str()
        .unwrap()
        .parse()
        .unwrap();
    let line = find_start(&fx.log(), id);
    let (status, body) = http(
        line["perry"]["url"].as_str().unwrap(),
        "POST",
        "/delegates",
        line["perry"]["token"].as_str(),
        Some(json!({"parent_session_id": id, "tool_call_id": "x", "task": "t"})),
    )
    .await;
    assert_eq!(status, 403, "{body}");
    parent.abort(&id.to_string()).await;
    fx.finish().await;
}

#[tokio::test]
async fn at_most_max_open_delegates_run_for_one_parent() {
    let fx = Fixture::with(|c| c.delegates.max_open = 2, true).await;
    let parent = fx.parent().await;
    let first = parent.create("a", "long").await.1["session_id"]
        .as_str()
        .unwrap()
        .to_owned();
    let second = parent.create("b", "long").await.1["session_id"]
        .as_str()
        .unwrap()
        .to_owned();
    // The third call waits for a slot. After the poll time it answers `queued`.
    let (status, body) = parent.create("c", "long").await;
    assert_eq!(
        (status, body["status"].as_str()),
        (202, Some("queued")),
        "{body}"
    );
    assert_eq!(fx.made.lock().unwrap().len(), 2);
    // Another parent has its own slots.
    let other = fx.parent().await;
    let (status, _) = other.create("a", "long").await;
    assert_eq!(status, 200);
    // The end of a delegate frees a slot, and the same call (the same key) goes on.
    assert_eq!(parent.abort(&first).await.1["status"], "aborted");
    let (status, body) = parent.create("c", "long").await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(fx.made.lock().unwrap().len(), 4);
    parent.abort(&second).await;
    parent.abort(body["session_id"].as_str().unwrap()).await;
    fx.finish().await;
}

#[tokio::test]
async fn an_unknown_delegate_is_a_runner_restart() {
    let fx = Fixture::new().await;
    let parent = fx.parent().await;
    let (status, body) = parent.result(&SessionId::new().to_string()).await;
    assert_eq!(status, 200);
    assert_eq!(body["status"], "failed");
    assert_eq!(body["text"], "runner restarted");
    fx.finish().await;
}

#[tokio::test]
async fn bad_requests_get_a_4xx_answer() {
    let fx = Fixture::new().await;
    let parent = fx.parent().await;
    assert_eq!(parent.create("c", "  ").await.0, 400);
    let (status, _) = http(
        &parent.url,
        "POST",
        "/delegates",
        Some(&parent.token),
        Some(json!({"x": 1})),
    )
    .await;
    assert_eq!(status, 400);
    assert_eq!(
        http(&parent.url, "GET", "/nothing", Some(&parent.token), None)
            .await
            .0,
        404
    );
    assert_eq!(parent.result("not-an-id").await.0, 400);
    assert_eq!(*fx.seen.lock().unwrap(), 0);
    fx.finish().await;
}

#[tokio::test]
async fn a_request_that_the_server_does_not_answer_times_out() {
    let fx = Fixture::with(
        |c| c.delegates.request_timeout = Duration::from_millis(200),
        false,
    )
    .await;
    let parent = fx.parent().await;
    let (status, body) = parent.create("c", "quick").await;
    assert_eq!(status, 503);
    assert_eq!(body["code"], "timeout", "{body}");
    assert_eq!(*fx.seen.lock().unwrap(), 1);
    fx.finish().await;
}

#[tokio::test]
async fn a_request_fails_when_the_connection_ends() {
    let fx = Fixture::with(
        |c| c.delegates.request_timeout = Duration::from_secs(20),
        false,
    )
    .await;
    let parent = fx.parent().await;
    let url = parent.url.clone();
    let (token, sid) = (parent.token.clone(), parent.sid);
    let call = tokio::spawn(async move {
        http(
            &url,
            "POST",
            "/delegates",
            Some(&token),
            Some(json!({"parent_session_id": sid, "tool_call_id": "c", "task": "t"})),
        )
        .await
    });
    let seen = fx.seen.clone();
    wait_for(|| *seen.lock().unwrap() == 1).await;
    fx.client.shutdown().await;
    let (status, body) = call.await.unwrap();
    assert_eq!(status, 503);
    assert_eq!(body["code"], "disconnected", "{body}");
    // Without a connection a new request fails at once.
    let (status, body) = parent.create("d", "t").await;
    assert_eq!((status, body["code"].as_str()), (503, Some("disconnected")));
    fx.serve.abort();
    fx.daemon.shutdown().await;
}

#[tokio::test]
async fn pi_starts_without_the_extension_when_it_is_off() {
    let fx = Fixture::with(|c| c.delegate_extension = None, true).await;
    let parent = fx.parent().await;
    assert!(
        !parent.line["args"]
            .as_array()
            .unwrap()
            .iter()
            .any(|a| a == "--extension")
    );
    fx.finish().await;
}

/// The extension sends a create request and leaves (an abort cancels its HTTP call). The
/// server still makes the delegate. The runner binds it to the parent, and the slot stays held.
#[tokio::test]
async fn a_client_that_leaves_during_the_create_does_not_lose_the_delegate() {
    let fx = Fixture::with(|c| c.delegates.max_open = 1, true).await;
    *fx.delay.lock().unwrap() = Duration::from_millis(300);
    let parent = fx.parent().await;
    let body = json!({"parent_session_id": parent.sid, "tool_call_id": "gone", "task": "long"})
        .to_string();
    let mut stream = tokio::net::TcpStream::connect(parent.url.trim_start_matches("http://"))
        .await
        .unwrap();
    let head = format!(
        "POST /delegates HTTP/1.1\r\nHost: x\r\nAuthorization: Bearer {}\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
        parent.token,
        body.len()
    );
    stream.write_all(head.as_bytes()).await.unwrap();
    wait_for(|| *fx.seen.lock().unwrap() == 1).await;
    drop(stream);
    let made = fx.made.clone();
    wait_for(|| made.lock().unwrap().len() == 1).await;
    let id = made.lock().unwrap().values().next().unwrap().to_string();
    tokio::time::sleep(Duration::from_millis(100)).await;

    // The parent owns the delegate and can abort it.
    let (status, body) = parent.result(&id).await;
    assert_eq!(
        (status, body["status"].as_str()),
        (200, Some("running")),
        "{body}"
    );
    // The slot is held: with one slot, the next call waits.
    *fx.delay.lock().unwrap() = Duration::ZERO;
    let (status, body) = parent.create("next", "quick").await;
    assert_eq!(
        (status, body["status"].as_str()),
        (202, Some("queued")),
        "{body}"
    );
    assert_eq!(parent.abort(&id).await.1["status"], "aborted");
    let (status, _) = parent.create("next", "quick").await;
    assert_eq!(status, 200);
    fx.finish().await;
}

/// A create call that gets no answer keeps its slot, because the server can still make the
/// delegate. The same call takes the slot back. Other calls cannot use it.
#[tokio::test]
async fn a_lost_answer_does_not_free_the_slot() {
    let fx = Fixture::with(
        |c| {
            c.delegates.max_open = 1;
            c.delegates.request_timeout = Duration::from_millis(200);
        },
        false,
    )
    .await;
    let parent = fx.parent().await;
    let (status, body) = parent.create("first", "quick").await;
    assert_eq!(
        (status, body["code"].as_str()),
        (503, Some("timeout")),
        "{body}"
    );
    // Another call finds no slot.
    let (status, body) = parent.create("second", "quick").await;
    assert_eq!(
        (status, body["status"].as_str()),
        (202, Some("queued")),
        "{body}"
    );
    // The first call asks again and uses its own slot (it reaches the server again).
    let (status, body) = parent.create("first", "quick").await;
    assert_eq!(
        (status, body["code"].as_str()),
        (503, Some("timeout")),
        "{body}"
    );
    assert_eq!(*fx.seen.lock().unwrap(), 2);
    fx.finish().await;
}
