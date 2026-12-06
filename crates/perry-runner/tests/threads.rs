//! Tests of the `read_thread` loopback routes (WI-072): the daemon runs in-process with the
//! fake pi. The test is the server (it starts the sessions and answers `readable_threads`) and
//! the extension (it calls the routes with the token of a session).
#![cfg(feature = "client")]

use std::path::{Path, PathBuf};
use std::time::Duration;

use perry_protocol::SessionId;
use std::sync::{Arc, Mutex};

use perry_protocol::runner::{RunnerRequest, RunnerResponse, ThreadInfo};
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
    /// What the fake server answers to `readable_threads`: a list, or `None` for an error.
    set: Arc<Mutex<Option<Vec<ThreadInfo>>>>,
    asked: Arc<Mutex<Vec<SessionId>>>,
    /// The other requests that the fake server got (`read_linked_thread`, `search_threads`).
    others: Arc<Mutex<Vec<RunnerRequest>>>,
    /// What the fake server answers to them. The default refuses.
    other_reply: Arc<Mutex<RunnerResponse>>,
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
        let set: Arc<Mutex<Option<Vec<ThreadInfo>>>> = Arc::default();
        let asked: Arc<Mutex<Vec<SessionId>>> = Arc::default();
        let others: Arc<Mutex<Vec<RunnerRequest>>> = Arc::default();
        let other_reply = Arc::new(Mutex::new(RunnerResponse::Error {
            code: "forbidden".into(),
            message: "this session cannot read that thread".into(),
        }));
        let (answer, log, responder) = (set.clone(), asked.clone(), client.clone());
        let (others_log, others_answer) = (others.clone(), other_reply.clone());
        tokio::spawn(async move {
            while let Some(event) = events.recv().await {
                let ClientEvent::Request { rid, body } = event else {
                    continue;
                };
                let RunnerRequest::ReadableThreads { session_id } = body else {
                    others_log.lock().unwrap().push(body);
                    responder.respond(rid, others_answer.lock().unwrap().clone());
                    continue;
                };
                log.lock().unwrap().push(session_id);
                let reply = match answer.lock().unwrap().clone() {
                    Some(threads) => RunnerResponse::ReadableThreads { threads },
                    None => RunnerResponse::Error {
                        code: "internal".into(),
                        message: "down".into(),
                    },
                };
                responder.respond(rid, reply);
            }
        });
        Self {
            dir,
            daemon,
            client,
            set,
            asked,
            others,
            other_reply,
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

    /// A session file of another thread.
    fn thread_file(&self, name: &str, entries: &[Value]) -> PathBuf {
        let path = self
            .sessions()
            .join(format!("2026-01-01T00-00-00-000Z_{name}.jsonl"));
        let mut text = json!({"type": "session", "version": 3, "id": name}).to_string();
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

fn thread(id: SessionId, relation: &str, file: Option<&Path>) -> ThreadInfo {
    ThreadInfo {
        id,
        title: Some(format!("Thread {relation}")),
        kind: "main".into(),
        status: "idle".into(),
        archived: false,
        relation: relation.into(),
        session_file: file.map(|f| f.display().to_string()),
        workspace_id: None,
        workspace_name: None,
    }
}

#[tokio::test]
async fn list_mode_gives_the_set_that_the_server_names_for_this_session() {
    let fx = Fixture::new().await;
    let file = fx.parent_file(&[user("p1", "start")]);
    let me = fx.start_parent(&file).await;
    let other = SessionId::new();
    *fx.set.lock().unwrap() = Some(vec![
        thread(other, "linked", None),
        thread(SessionId::new(), "child", None),
    ]);
    let c = creds(&fx.start_line(me));
    let (status, list) = get(&c, "/threads").await;
    assert_eq!(status, 200, "{list}");
    assert_eq!(list["threads"].as_array().unwrap().len(), 2);
    assert_eq!(list["threads"][0]["id"], other.to_string());
    assert_eq!(list["threads"][0]["relation"], "linked");
    // The question names the session of the token, nothing else.
    assert_eq!(fx.asked.lock().unwrap().as_slice(), &[me]);
    fx.finish().await;
}

#[tokio::test]
async fn read_mode_reads_a_linked_thread_from_its_file_and_pages_it() {
    let fx = Fixture::new().await;
    let me = fx
        .start_parent(&fx.parent_file(&[user("p1", "start")]))
        .await;
    let entries: Vec<Value> = (0..5)
        .map(|i| user(&format!("e{i}"), &format!("text {i}")))
        .collect();
    let file = fx.thread_file("linked", &entries);
    let target = SessionId::new();
    *fx.set.lock().unwrap() = Some(vec![thread(target, "linked", Some(&file))]);
    let c = creds(&fx.start_line(me));
    let (status, page) = get(&c, &format!("/threads/{target}/entries?limit=2")).await;
    assert_eq!(status, 200, "{page}");
    assert_eq!(page["live"], false);
    assert_eq!(page["total"], 5);
    assert_eq!(page["items"][0]["text"], "text 4");
    assert_eq!(page["items"][1]["text"], "text 3");
    assert_eq!(page["next_before"], 3);
    assert_eq!(page["thread"]["id"], target.to_string());
    assert_eq!(page["thread"]["relation"], "linked");
    let (_, older) = get(&c, &format!("/threads/{target}/entries?limit=10&before=3")).await;
    assert_eq!(older["items"].as_array().unwrap().len(), 3);
    assert!(older["next_before"].is_null());
    // A bad number is a 400.
    let (status, _) = get(&c, &format!("/threads/{target}/entries?limit=abc")).await;
    assert_eq!(status, 400);
    fx.finish().await;
}

#[tokio::test]
async fn read_mode_reads_a_live_thread_and_the_parent_word_finds_the_parent() {
    let fx = Fixture::new().await;
    let parent_file = fx.parent_file(&[user("e0", "parent text")]);
    let parent = fx.start_parent(&parent_file).await;
    let me = SessionId::new();
    fx.client
        .start_session(
            me,
            StartSession {
                cwd: fx.dir.path().display().to_string(),
                env: fx.env(),
                delegate: true,
                ..StartSession::default()
            },
        )
        .await
        .unwrap();
    // The parent has a live process, and the set has a wrong file: the live read wins.
    *fx.set.lock().unwrap() = Some(vec![thread(parent, "parent", None)]);
    let c = creds(&fx.start_line(me));
    let (status, page) = get(&c, "/threads/parent/entries").await;
    assert_eq!(status, 200, "{page}");
    assert_eq!(page["live"], true);
    assert_eq!(page["items"][0]["text"], "parent text");
    // The id works too.
    let (status, page) = get(&c, &format!("/threads/{parent}/entries")).await;
    assert_eq!(status, 200, "{page}");
    // A thread without a file and without a process has no transcript.
    let lonely = SessionId::new();
    *fx.set.lock().unwrap() = Some(vec![thread(lonely, "linked", None)]);
    let (_, page) = get(&c, &format!("/threads/{lonely}/entries")).await;
    assert_eq!(page["no_transcript"], true);
    assert_eq!(page["total"], 0);
    fx.finish().await;
}

#[tokio::test]
async fn a_thread_outside_the_set_is_refused_and_the_set_is_read_at_each_call() {
    let fx = Fixture::new().await;
    let me = fx
        .start_parent(&fx.parent_file(&[user("p1", "start")]))
        .await;
    let secret_file = fx.thread_file("secret", &[user("s1", "SECRET")]);
    let target = SessionId::new();
    let c = creds(&fx.start_line(me));
    // Not in the set: the server decides (WI-146), and it refuses. The file path is not enough.
    *fx.set.lock().unwrap() = Some(vec![]);
    let (status, body) = get(&c, &format!("/threads/{target}/entries")).await;
    assert_eq!(status, 403, "{body}");
    assert!(!body.to_string().contains("SECRET"));
    assert_eq!(
        fx.others.lock().unwrap().as_slice(),
        &[RunnerRequest::ReadLinkedThread {
            session_id: me,
            thread_id: target,
            before: None,
            limit: None,
            max_chars_per_item: None,
        }]
    );
    let (status, _) = get(&c, "/threads/parent/entries").await;
    assert_eq!(status, 403, "a thread with no parent has no parent word");
    // The server adds it: the next call reads it. The server removes it: the next call refuses.
    *fx.set.lock().unwrap() = Some(vec![thread(target, "linked", Some(&secret_file))]);
    let (status, page) = get(&c, &format!("/threads/{target}/entries")).await;
    assert_eq!(status, 200);
    assert_eq!(page["items"][0]["text"], "SECRET");
    *fx.set.lock().unwrap() = Some(vec![]);
    let (status, _) = get(&c, &format!("/threads/{target}/entries")).await;
    assert_eq!(status, 403);
    // A bad id is a 400. A server error fails closed (no read, no list).
    let (status, _) = get(&c, "/threads/not-an-id/entries").await;
    assert_eq!(status, 400);
    *fx.set.lock().unwrap() = None;
    let (status, _) = get(&c, &format!("/threads/{target}/entries")).await;
    assert_eq!(status, 502);
    let (status, _) = get(&c, "/threads").await;
    assert_eq!(status, 502);
    fx.finish().await;
}

fn reply_with(fx: &Fixture, response: RunnerResponse) {
    *fx.other_reply.lock().unwrap() = response;
}

fn failure(code: &str, message: &str) -> RunnerResponse {
    RunnerResponse::Error {
        code: code.into(),
        message: message.into(),
    }
}

#[tokio::test]
async fn a_thread_outside_the_set_is_read_through_the_server() {
    let fx = Fixture::new().await;
    let me = fx
        .start_parent(&fx.parent_file(&[user("p1", "start")]))
        .await;
    *fx.set.lock().unwrap() = Some(vec![]);
    let c = creds(&fx.start_line(me));
    let target = SessionId::new();
    let page = json!({"status": "idle", "live": false, "total": 1,
        "items": [{"position": 0, "id": "a", "role": "user", "text": "from the other workspace"}],
        "next_before": null, "thread": {"id": target.to_string(), "relation": "linked_workspace",
        "workspace": {"name": "Fabrum", "slug": "fabrum"}}});
    reply_with(&fx, RunnerResponse::LinkedThreadPage { page: page.clone() });
    let (status, got) = get(
        &c,
        &format!("/threads/{target}/entries?before=5&limit=2&max_chars_per_item=40"),
    )
    .await;
    assert_eq!(status, 200, "{got}");
    assert_eq!(got, page);
    // The request has the session of the token and the paging. The body has no other field.
    assert_eq!(
        fx.others.lock().unwrap().as_slice(),
        &[RunnerRequest::ReadLinkedThread {
            session_id: me,
            thread_id: target,
            before: Some(5),
            limit: Some(2),
            max_chars_per_item: Some(40),
        }]
    );
    // A thread in the readable set does not go to the server.
    let own = SessionId::new();
    let file = fx.thread_file("own", &[user("o1", "own text")]);
    *fx.set.lock().unwrap() = Some(vec![thread(own, "linked", Some(&file))]);
    let (status, got) = get(&c, &format!("/threads/{own}/entries")).await;
    assert_eq!(status, 200, "{got}");
    assert_eq!(fx.others.lock().unwrap().len(), 1);
    // The word `parent` without a parent is refused here, with no question to the server.
    let (status, _) = get(&c, "/threads/parent/entries").await;
    assert_eq!(status, 403);
    assert_eq!(fx.others.lock().unwrap().len(), 1);
    fx.finish().await;
}

#[tokio::test]
async fn the_errors_of_the_server_keep_their_meaning_for_a_read_and_a_search() {
    let fx = Fixture::new().await;
    let me = fx
        .start_parent(&fx.parent_file(&[user("p1", "start")]))
        .await;
    *fx.set.lock().unwrap() = Some(vec![]);
    let c = creds(&fx.start_line(me));
    let target = SessionId::new();
    for (code, expected) in [
        ("not_found", 404),
        ("forbidden", 403),
        ("conflict", 409),
        ("rate_limited", 429),
        ("invalid_request", 400),
        ("unsupported", 501),
        ("unavailable", 503),
        ("internal", 502),
    ] {
        reply_with(&fx, failure(code, &format!("text of {code}")));
        let (status, body) = get(&c, &format!("/threads/{target}/entries")).await;
        assert_eq!(status, expected, "read, {code}: {body}");
        assert!(
            body.to_string().contains(&format!("text of {code}")),
            "{body}"
        );
        let (status, body) = get(&c, "/threads/search?query=x").await;
        assert_eq!(status, expected, "search, {code}: {body}");
        assert!(
            body.to_string().contains(&format!("text of {code}")),
            "{body}"
        );
    }
    fx.finish().await;
}

#[tokio::test]
async fn the_search_route_asks_the_server_with_the_decoded_query() {
    let fx = Fixture::new().await;
    let me = fx
        .start_parent(&fx.parent_file(&[user("p1", "start")]))
        .await;
    let c = creds(&fx.start_line(me));
    reply_with(
        &fx,
        RunnerResponse::ThreadSearch {
            hits: vec![],
            notes: vec![],
        },
    );
    let (status, body) = get(&c, "/threads/search?query=%22a%20phrase%22+word").await;
    assert_eq!(status, 200, "{body}");
    assert_eq!(body, json!({"hits": [], "notes": []}));
    let thread_id = SessionId::new();
    let (status, _) = get(
        &c,
        &format!("/threads/search?query=caf%C3%A9&workspace=fabrum&thread={thread_id}&limit=5"),
    )
    .await;
    assert_eq!(status, 200);
    assert_eq!(
        fx.others.lock().unwrap().as_slice(),
        &[
            RunnerRequest::SearchThreads {
                session_id: me,
                query: "\"a phrase\" word".into(),
                workspace: None,
                thread: None,
                limit: None,
            },
            RunnerRequest::SearchThreads {
                session_id: me,
                query: "café".into(),
                workspace: Some("fabrum".into()),
                thread: Some(thread_id.to_string()),
                limit: Some(5),
            },
        ]
    );
    // An empty query and a bad limit are refused here. The server is not asked.
    let (status, _) = get(&c, "/threads/search?query=").await;
    assert_eq!(status, 400);
    let (status, _) = get(&c, "/threads/search").await;
    assert_eq!(status, 400);
    let (status, _) = get(&c, "/threads/search?query=x&limit=abc").await;
    assert_eq!(status, 400);
    assert_eq!(fx.others.lock().unwrap().len(), 2);
    fx.finish().await;
}

#[tokio::test]
async fn the_server_reads_and_searches_files_in_the_session_directory_only() {
    use perry_protocol::runner::SearchFile;
    use perry_runner::client::ClientError;

    let fx = Fixture::new().await;
    let entries: Vec<Value> = (0..4)
        .map(|i| user(&format!("e{i}"), &format!("text {i} needle")))
        .collect();
    let inside = fx.thread_file("inside", &entries);
    let outside = fx.dir.path().join("outside.jsonl");
    std::fs::write(
        &outside,
        format!(
            "{}\n{}\n",
            json!({"type": "session", "version": 3, "id": "x"}),
            user("s1", "SECRET needle")
        ),
    )
    .unwrap();
    let path = |p: &Path| p.display().to_string();
    // A read gives the page of the file, with the paging of the server.
    let page = fx
        .client
        .read_thread_file(path(&inside), "idle".into(), Some(3), Some(2), None)
        .await
        .unwrap();
    assert_eq!(page["total"], 4);
    assert_eq!(page["items"][0]["position"], 2);
    assert_eq!(page["items"][0]["text"], "text 2 needle");
    assert_eq!(page["next_before"], 1);
    // A file outside the session directory is refused, also with a `..` part.
    for bad in [
        path(&outside),
        format!("{}/../../outside.jsonl", fx.sessions().display()),
    ] {
        match fx
            .client
            .read_thread_file(bad.clone(), "idle".into(), None, None, None)
            .await
        {
            Err(ClientError::Remote { code, .. }) => assert_eq!(code, "invalid_input", "{bad}"),
            other => panic!("expected a refusal for {bad}, got {other:?}"),
        }
    }
    match fx
        .client
        .read_thread_file(
            path(&fx.sessions().join("none.jsonl")),
            "idle".into(),
            None,
            None,
            None,
        )
        .await
    {
        Err(ClientError::Remote { code, .. }) => assert_eq!(code, "not_found"),
        other => panic!("expected not_found, got {other:?}"),
    }
    // A search skips the file outside and finds the hits of the file inside.
    let file = |p: &Path| SearchFile {
        thread_id: SessionId::new(),
        title: None,
        file: path(p),
    };
    let (hits, incomplete) = fx
        .client
        .search_thread_files("NEEDLE text".into(), vec![file(&outside), file(&inside)], 3)
        .await
        .unwrap();
    assert!(!incomplete);
    assert_eq!(hits.len(), 3, "{hits:?}");
    assert!(hits.iter().all(|h| !h.snippet.contains("SECRET")));
    // A bad query is refused by the runner.
    match fx
        .client
        .search_thread_files("\"open".into(), vec![], 3)
        .await
    {
        Err(ClientError::Remote { code, .. }) => assert_eq!(code, "invalid_input"),
        other => panic!("expected a refusal, got {other:?}"),
    }
    // The reads started no pi process.
    assert!(!fx.log().exists());
    fx.finish().await;
}

#[tokio::test]
async fn the_server_reads_files_under_a_root_in_the_workspace_only() {
    use perry_runner::client::ClientError;

    let fx = Fixture::new().await;
    let ws = fx.dir.path().join("ws");
    let root = ws.join("worktrees/app/w1");
    std::fs::create_dir_all(root.join("src")).unwrap();
    std::fs::write(root.join("src/main.rs"), "fn main() {}\nlet needle = 1;\n").unwrap();
    std::fs::write(fx.dir.path().join("outside.txt"), "SECRET needle\n").unwrap();
    let root_text = root.display().to_string();
    // A file page, a directory list and a search.
    let page = fx
        .client
        .read_workspace_files(root_text.clone(), "src/main.rs".into(), None, Some(2), None)
        .await
        .unwrap();
    assert_eq!(page["kind"], "file");
    assert_eq!(page["lines"], json!(["let needle = 1;"]));
    assert_eq!(page["total_lines"], 2);
    let list = fx
        .client
        .read_workspace_files(root_text.clone(), "".into(), None, None, None)
        .await
        .unwrap();
    assert_eq!(list["entries"][0]["name"], "src");
    let found = fx
        .client
        .read_workspace_files(
            root_text.clone(),
            ".".into(),
            Some("NEEDLE".into()),
            None,
            Some(5),
        )
        .await
        .unwrap();
    assert_eq!(found["hits"][0]["path"], "src/main.rs");
    assert_eq!(found["hits"][0]["line"], 2);
    // A path outside the root, and a bad query, are refused.
    for (path, query) in [
        ("../../../../outside.txt", None),
        ("src", Some("\"open".to_owned())),
    ] {
        match fx
            .client
            .read_workspace_files(root_text.clone(), path.into(), query, None, None)
            .await
        {
            Err(ClientError::Remote { code, .. }) => assert_eq!(code, "invalid_input", "{path}"),
            other => panic!("expected a refusal for {path}, got {other:?}"),
        }
    }
    // A root outside the workspace container is refused, and a missing root is not found.
    match fx
        .client
        .read_workspace_files(
            fx.dir.path().display().to_string(),
            "outside.txt".into(),
            None,
            None,
            None,
        )
        .await
    {
        Err(ClientError::Remote { code, .. }) => assert_eq!(code, "invalid_input"),
        other => panic!("expected a refusal, got {other:?}"),
    }
    match fx
        .client
        .read_workspace_files(
            ws.join("gone").display().to_string(),
            "".into(),
            None,
            None,
            None,
        )
        .await
    {
        Err(ClientError::Remote { code, .. }) => assert_eq!(code, "not_found"),
        other => panic!("expected not_found, got {other:?}"),
    }
    fx.finish().await;
}

#[tokio::test]
async fn the_loopback_sends_a_file_read_to_the_server() {
    let fx = Fixture::new().await;
    let me = fx
        .start_parent(&fx.parent_file(&[user("p1", "start")]))
        .await;
    let c = creds(&fx.start_line(me));
    let result = json!({"kind": "dir", "entries": [], "workspace": {"slug": "fabrum"}});
    reply_with(
        &fx,
        RunnerResponse::WorkspaceFiles {
            result: result.clone(),
        },
    );
    // An empty path is the root. The words of the query are decoded.
    let (status, got) = get(
        &c,
        "/threads/files?project=app&workspace=Fab%20rum&path=&query=two+words&limit=9",
    )
    .await;
    assert_eq!(status, 200, "{got}");
    assert_eq!(got, result);
    let (status, _) = get(
        &c,
        "/threads/files?thread=parent&path=src%2Fmain.rs&offset=11",
    )
    .await;
    assert_eq!(status, 200);
    assert_eq!(
        fx.others.lock().unwrap().as_slice(),
        &[
            RunnerRequest::ReadWorkspaceFiles {
                session_id: me,
                thread: None,
                project: Some("app".into()),
                workspace: Some("Fab rum".into()),
                path: String::new(),
                query: Some("two words".into()),
                offset: None,
                limit: Some(9),
            },
            RunnerRequest::ReadWorkspaceFiles {
                session_id: me,
                thread: Some("parent".into()),
                project: None,
                workspace: None,
                path: "src/main.rs".into(),
                query: None,
                offset: Some(11),
                limit: None,
            },
        ]
    );
    // A missing path and a bad number are 400. A server refusal keeps its status.
    assert_eq!(get(&c, "/threads/files?thread=parent").await.0, 400);
    assert_eq!(
        get(&c, "/threads/files?thread=parent&path=&limit=x")
            .await
            .0,
        400
    );
    reply_with(
        &fx,
        failure("conflict", "no_worktree: this thread has no worktree"),
    );
    assert_eq!(get(&c, "/threads/files?thread=parent&path=").await.0, 409);
    reply_with(&fx, failure("unsupported", "too old"));
    assert_eq!(get(&c, "/threads/files?thread=parent&path=").await.0, 501);
    fx.finish().await;
}
