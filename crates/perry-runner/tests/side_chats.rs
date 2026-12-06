//! Tests of the side chat loopback routes (WI-063): the daemon runs in-process with the fake
//! pi. The test is the server (it starts the parent and the side chat through `RunnerClient`)
//! and the extension (it calls the loopback routes with the token of the side chat).
#![cfg(feature = "client")]

use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::Duration;

use perry_protocol::SessionId;
use perry_protocol::runner::SideChatOf;
use perry_runner::client::{ClientConfig, RunnerClient, StartSession};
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
        let (client, _events) = RunnerClient::connect(c).await.unwrap();
        Self {
            dir,
            daemon,
            client,
        }
    }

    fn sessions(&self) -> PathBuf {
        self.dir.path().join("ws/sessions")
    }

    fn log(&self) -> PathBuf {
        self.dir.path().join("pi.log")
    }

    fn env(&self) -> std::collections::BTreeMap<String, String> {
        [
            ("FAKE_PI_LOG".to_owned(), self.log().display().to_string()),
            ("FAKE_PI_REAL_ENTRIES".to_owned(), "1".to_owned()),
        ]
        .into()
    }

    /// Write a parent session file with the given entries and return its path.
    fn parent_file(&self, entries: &[Value]) -> PathBuf {
        let path = self
            .sessions()
            .join("2026-01-01T00-00-00-000Z_parent.jsonl");
        let mut text = json!({"type": "session", "version": 3, "id": "parent"}).to_string();
        text.push('\n');
        for e in entries {
            text.push_str(&format!("{e}\n"));
        }
        std::fs::write(&path, text).unwrap();
        path
    }

    async fn start_parent(&self, file: &Path) -> SessionId {
        let sid = SessionId::new();
        self.client
            .start_session(
                sid,
                StartSession {
                    cwd: self.dir.path().display().to_string(),
                    pi_session_file: Some(file.display().to_string()),
                    env: self.env(),
                    ..StartSession::default()
                },
            )
            .await
            .unwrap();
        sid
    }

    /// Start (or resume) a side chat. Returns the session id, the fork point that the runner
    /// reported, and the side chat file.
    async fn start_side(
        &self,
        id: SessionId,
        parent: SessionId,
        parent_file: &Path,
        stored_fork: Option<String>,
        fork: bool,
        resume_file: Option<&str>,
    ) -> (Option<String>, String) {
        let started = self
            .client
            .start_session(
                id,
                StartSession {
                    cwd: self.dir.path().display().to_string(),
                    env: self.env(),
                    delegate: true,
                    pi_session_file: resume_file.map(str::to_owned),
                    fork_from: fork.then(|| parent_file.display().to_string()),
                    side_chat_of: Some(SideChatOf {
                        parent_session_id: parent,
                        parent_pi_session_file: Some(parent_file.display().to_string()),
                        fork_entry_id: stored_fork,
                    }),
                    ..StartSession::default()
                },
            )
            .await
            .unwrap();
        (started.fork_entry_id, started.pi_session_file.unwrap())
    }

    fn start_line(&self, id: SessionId) -> Value {
        let want = id.to_string();
        for _ in 0..200 {
            if let Ok(text) = std::fs::read_to_string(self.log()) {
                let found = text
                    .lines()
                    .map(|l| serde_json::from_str::<Value>(l).unwrap())
                    .rfind(|v| v["perry"]["session"] == json!(want));
                if let Some(found) = found {
                    return found;
                }
            }
            std::thread::sleep(Duration::from_millis(25));
        }
        panic!("no start record for {id}");
    }

    async fn finish(self) {
        self.client.shutdown().await;
        self.daemon.shutdown().await;
    }
}

fn user(id: &str, text: &str) -> Value {
    json!({"type": "message", "id": id, "message": {"role": "user", "content": text}})
}

fn assistant(id: &str, text: &str) -> Value {
    json!({"type": "message", "id": id,
           "message": {"role": "assistant", "content": [{"type": "text", "text": text}]}})
}

fn append(path: &Path, entries: &[Value]) {
    let mut f = std::fs::OpenOptions::new().append(true).open(path).unwrap();
    for e in entries {
        writeln!(f, "{e}").unwrap();
    }
}

struct Creds {
    url: String,
    token: String,
}

fn creds(line: &Value) -> Creds {
    Creds {
        url: line["perry"]["url"].as_str().unwrap().to_owned(),
        token: line["perry"]["token"].as_str().unwrap().to_owned(),
    }
}

async fn get(c: &Creds, path: &str) -> (u16, Value) {
    let addr = c.url.trim_start_matches("http://");
    let mut stream = tokio::net::TcpStream::connect(addr).await.unwrap();
    let head = format!(
        "GET {path} HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\nAuthorization: Bearer {}\r\n\r\n",
        c.token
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

/// What the extension does after the hook: it stores the context as a custom message.
fn store_context(side_file: &str, through: Option<&str>, id: &str) {
    append(
        Path::new(side_file),
        &[
            json!({"type": "custom_message", "customType": "perry-side-chat-context",
                 "content": "x", "display": false, "id": id,
                 "details": {"through_entry_id": through}}),
        ],
    );
}

#[tokio::test]
async fn the_fork_point_and_the_env_of_a_side_chat() {
    let fx = Fixture::new().await;
    let file = fx.parent_file(&[user("p1", "start"), assistant("p2", "ok")]);
    let parent = fx.start_parent(&file).await;
    let side = SessionId::new();
    let (fork, _) = fx.start_side(side, parent, &file, None, true, None).await;
    assert_eq!(fork.as_deref(), Some("p2"));
    let line = fx.start_line(side);
    assert_eq!(line["perry"]["kind"], "side_chat");
    assert_eq!(line["perry"]["parent"], json!(parent.to_string()));
    assert_eq!(line["perry"]["depth"], "1");
    // The parent is a normal session: no side chat env.
    assert!(fx.start_line(parent)["perry"]["kind"].is_null());
    fx.finish().await;
}

#[tokio::test]
async fn an_empty_parent_gives_no_fork_point_and_a_block_that_says_so() {
    let fx = Fixture::new().await;
    // The parent has no session file: the side chat starts empty.
    let parent = SessionId::new();
    let missing = fx.sessions().join("nothing.jsonl");
    let side = SessionId::new();
    let (fork, side_file) = fx
        .start_side(side, parent, &missing, None, true, None)
        .await;
    assert_eq!(fork, None);
    let c = creds(&fx.start_line(side));
    let (status, body) = get(&c, "/side-chat/context").await;
    assert_eq!(status, 200, "{body}");
    let text = body["text"].as_str().unwrap();
    assert!(
        text.contains("The main session has no transcript yet."),
        "{text}"
    );
    assert!(body["through_entry_id"].is_null());
    let _ = side_file;
    fx.finish().await;
}

#[tokio::test]
async fn the_first_block_then_deltas_and_the_cursor_after_a_restart() {
    let fx = Fixture::new().await;
    let file = fx.parent_file(&[user("p1", "start"), assistant("p2", "ok")]);
    let parent = fx.start_parent(&file).await;
    let side = SessionId::new();
    let (fork, side_file) = fx.start_side(side, parent, &file, None, true, None).await;
    assert_eq!(fork.as_deref(), Some("p2"));
    let c = creds(&fx.start_line(side));

    // The parent changes after the fork.
    append(
        &file,
        &[
            user("p3", "add a test"),
            assistant("p4", "I added the test"),
        ],
    );
    let (_, first) = get(&c, "/side-chat/context").await;
    let text = first["text"].as_str().unwrap();
    assert!(text.starts_with("You are in a side chat beside the main session."));
    assert!(text.contains("- User: add a test"));
    assert!(text.contains("- Assistant: I added the test"));
    // Items before the fork point are not in the block.
    assert!(!text.contains("- User: start"));
    assert!(text.contains("read_thread"));
    assert_eq!(first["through_entry_id"], "p4");
    store_context(&side_file, Some("p4"), "c1");

    // No new item: nothing is added.
    let (_, none) = get(&c, "/side-chat/context").await;
    assert!(none["text"].is_null(), "{none}");
    assert_eq!(none["through_entry_id"], "p4");

    // A new item: only a delta block with the new item.
    append(&file, &[user("p5", "now the docs")]);
    let (_, delta) = get(&c, "/side-chat/context").await;
    let text = delta["text"].as_str().unwrap();
    assert!(text.starts_with("Main session activity since your last turn:"));
    assert!(text.contains("- User: now the docs"));
    assert!(!text.contains("add a test"));
    assert_eq!(delta["through_entry_id"], "p5");
    store_context(&side_file, Some("p5"), "c2");

    // A runner restart: the side chat starts again from its file and the stored fork point.
    fx.client.stop_session(side).await.unwrap();
    fx.client.remove_session(side).await.unwrap();
    fx.start_side(side, parent, &file, fork.clone(), false, Some(&side_file))
        .await;
    let c = creds(&fx.start_line(side));
    let (_, again) = get(&c, "/side-chat/context").await;
    assert!(again["text"].is_null(), "the cursor survives: {again}");
    append(&file, &[assistant("p6", "docs done")]);
    let (_, delta) = get(&c, "/side-chat/context").await;
    let text = delta["text"].as_str().unwrap();
    assert!(text.contains("- Assistant: docs done"));
    assert!(!text.contains("now the docs"));
    fx.finish().await;
}

#[tokio::test]
async fn the_first_block_keeps_the_newest_items_under_the_cap() {
    let fx = Fixture::new().await;
    let file = fx.parent_file(&[user("p0", "start")]);
    let parent = fx.start_parent(&file).await;
    let side = SessionId::new();
    fx.start_side(side, parent, &file, None, true, None).await;
    let c = creds(&fx.start_line(side));
    let many: Vec<Value> = (1..=300)
        .map(|i| {
            user(
                &format!("m{i}"),
                &format!("question number {i:03} {}", "x".repeat(80)),
            )
        })
        .collect();
    append(&file, &many);
    let (_, body) = get(&c, "/side-chat/context").await;
    let text = body["text"].as_str().unwrap();
    assert!(text.chars().count() <= 8000);
    assert!(text.contains("- Earlier items cut."));
    assert!(text.contains("question number 300"));
    assert!(!text.contains("question number 001"));
    assert_eq!(body["through_entry_id"], "m300");
    fx.finish().await;
}

#[tokio::test]
async fn the_read_tool_pages_a_running_parent_and_a_stopped_parent() {
    let fx = Fixture::new().await;
    let entries: Vec<Value> = (0..5)
        .map(|i| user(&format!("e{i}"), &format!("text {i}")))
        .collect();
    let file = fx.parent_file(&entries);
    let parent = fx.start_parent(&file).await;
    let side = SessionId::new();
    fx.start_side(side, parent, &file, None, true, None).await;
    let c = creds(&fx.start_line(side));

    // The parent runs (a live process): the answer comes from `get_entries`.
    let (status, page) = get(&c, "/side-chat/parent/entries?limit=2").await;
    assert_eq!(status, 200, "{page}");
    assert_eq!(page["live"], true);
    assert_eq!(page["status"], "idle");
    assert_eq!(page["items"][0]["text"], "text 4");
    assert_eq!(page["items"][1]["text"], "text 3");
    assert_eq!(page["next_before"], 3);
    let (_, older) = get(&c, "/side-chat/parent/entries?limit=10&before=3").await;
    assert_eq!(older["items"].as_array().unwrap().len(), 3);
    assert!(older["next_before"].is_null());

    // The parent stops: the same page comes from its file.
    fx.client.stop_session(parent).await.unwrap();
    append(&file, &[user("e5", "text 5")]);
    let (_, stopped) = get(&c, "/side-chat/parent/entries?limit=2").await;
    assert_eq!(stopped["live"], false);
    assert_eq!(stopped["items"][0]["text"], "text 5");
    assert_eq!(stopped["total"], 6);

    // A bad number is a 400. A parent id in the query is ignored (no such parameter).
    let (status, _) = get(&c, "/side-chat/parent/entries?limit=abc").await;
    assert_eq!(status, 400);
    fx.finish().await;
}

#[tokio::test]
async fn only_a_side_chat_can_use_the_side_chat_routes() {
    let fx = Fixture::new().await;
    let file = fx.parent_file(&[user("p1", "start")]);
    let parent = fx.start_parent(&file).await;
    let c = creds(&fx.start_line(parent));
    let (status, _) = get(&c, "/side-chat/context").await;
    assert_eq!(status, 403);
    let (status, _) = get(&c, "/side-chat/parent/entries").await;
    assert_eq!(status, 403);
    let bad = Creds {
        url: c.url.clone(),
        token: "nope".into(),
    };
    let (status, _) = get(&bad, "/side-chat/context").await;
    assert_eq!(status, 401);
    fx.finish().await;
}

#[tokio::test]
async fn a_context_message_that_the_parent_file_holds_is_not_a_cursor() {
    let fx = Fixture::new().await;
    // A parent file that holds a context message (for example a copy of a side chat file).
    let stray = json!({"type": "custom_message", "customType": "perry-side-chat-context",
                       "content": "x", "display": false, "id": "p2",
                       "details": {"through_entry_id": "p1"}});
    let file = fx.parent_file(&[user("p1", "start"), stray]);
    let parent = fx.start_parent(&file).await;
    let side = SessionId::new();
    let (fork, _) = fx.start_side(side, parent, &file, None, true, None).await;
    assert_eq!(fork.as_deref(), Some("p2"));
    let c = creds(&fx.start_line(side));
    // The side chat has no message of its own: this is its first turn.
    let (_, body) = get(&c, "/side-chat/context").await;
    let text = body["text"].as_str().expect("the first block");
    assert!(text.starts_with("You are in a side chat"), "{text}");
    fx.finish().await;
}
