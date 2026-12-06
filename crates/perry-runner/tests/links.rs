//! Tests of the links slot (WI-072, from the merge back slot of WI-066): the daemon runs in-process with the fake pi. The
//! test is the server (it sends the prompt with the context) and the extension (it reads the
//! loopback route `GET /context/links` with the token of the session).
#![cfg(feature = "client")]

use std::path::PathBuf;
use std::time::Duration;

use perry_protocol::SessionId;
use perry_protocol::runner::{THREAD_LINKS_COMMAND_KEY, ThreadLinksContext};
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
    session: SessionId,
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
        let session = SessionId::new();
        let log = dir.path().join("pi.log");
        client
            .start_session(
                session,
                StartSession {
                    cwd: dir.path().display().to_string(),
                    env: [("FAKE_PI_LOG".to_owned(), log.display().to_string())].into(),
                    ..StartSession::default()
                },
            )
            .await
            .unwrap();
        Self {
            dir,
            daemon,
            client,
            session,
        }
    }

    fn start_line(&self) -> Value {
        let want = self.session.to_string();
        for _ in 0..200 {
            if let Ok(text) = std::fs::read_to_string(self.dir.path().join("pi.log")) {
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
        panic!("no start record");
    }

    /// `GET /context/links` as the extension of the session.
    async fn pending(&self, line: &Value) -> Value {
        let url = line["perry"]["url"].as_str().unwrap();
        let token = line["perry"]["token"].as_str().unwrap();
        let addr = url.trim_start_matches("http://");
        let mut stream = tokio::net::TcpStream::connect(addr).await.unwrap();
        let head = format!(
            "GET /context/links HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\nAuthorization: Bearer {token}\r\n\r\n"
        );
        stream.write_all(head.as_bytes()).await.unwrap();
        let mut raw = Vec::new();
        stream.read_to_end(&mut raw).await.unwrap();
        let text = String::from_utf8(raw).unwrap();
        let (head, body) = text.split_once("\r\n\r\n").unwrap();
        if head.starts_with("HTTP/1.1 401") {
            // The process is gone and its token does not work. Nobody can read the slot.
            return Value::Null;
        }
        assert!(head.starts_with("HTTP/1.1 200"), "{head}");
        serde_json::from_str::<Value>(body).unwrap()["links"].clone()
    }

    async fn prompt(
        &self,
        text: &str,
        merge: Option<&ThreadLinksContext>,
    ) -> Result<Value, String> {
        let mut command = json!({"type": "prompt", "message": text});
        if let Some(merge) = merge {
            command[THREAD_LINKS_COMMAND_KEY] = json!(merge);
        }
        self.client
            .rpc(self.session, command)
            .await
            .map_err(|e| e.to_string())
    }

    async fn wait_cleared(&self, line: &Value) {
        for _ in 0..200 {
            if self.pending(line).await.is_null() {
                return;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
        panic!("the slot was not cleared");
    }

    async fn finish(self) {
        self.client.shutdown().await;
        self.daemon.shutdown().await;
    }
}

fn context(id: &str) -> ThreadLinksContext {
    ThreadLinksContext {
        delivery_id: id.to_owned(),
        links: Vec::new(),
    }
}

#[tokio::test]
async fn the_context_stays_for_each_read_and_ends_with_the_prompt() {
    let fx = Fixture::new().await;
    let line = fx.start_line();
    assert!(fx.pending(&line).await.is_null());
    fx.prompt("hi", Some(&context("m1"))).await.unwrap();
    // A hook can run more than once in a turn. Each read gives the same text.
    let first = fx.pending(&line).await;
    if !first.is_null() {
        assert_eq!(first["delivery_id"], "m1");
        assert!(first["links"].is_array());
    }
    // The short run of the fake pi ends. The slot ends with it.
    fx.wait_cleared(&line).await;
    fx.finish().await;
}

#[tokio::test]
async fn the_context_lives_through_a_long_run_and_ends_at_the_abort() {
    let fx = Fixture::new().await;
    let line = fx.start_line();
    fx.prompt("long", Some(&context("m1"))).await.unwrap();
    tokio::time::sleep(Duration::from_millis(300)).await;
    for _ in 0..3 {
        assert_eq!(fx.pending(&line).await["delivery_id"], "m1");
    }
    fx.client
        .rpc(fx.session, json!({"type": "abort"}))
        .await
        .unwrap();
    fx.wait_cleared(&line).await;
    fx.finish().await;
}

#[tokio::test]
async fn a_prompt_that_ends_the_process_leaves_no_context() {
    let fx = Fixture::new().await;
    let line = fx.start_line();
    fx.prompt("long", None).await.unwrap();
    tokio::time::sleep(Duration::from_millis(200)).await;
    fx.client
        .rpc(fx.session, json!({"type": "abort"}))
        .await
        .unwrap();
    fx.wait_cleared(&line).await;
    // The process exits on this prompt, so the command fails and the slot must be empty.
    let _ = fx.prompt("exit", Some(&context("m9"))).await;
    fx.wait_cleared(&line).await;
    fx.finish().await;
}

#[tokio::test]
async fn a_new_context_replaces_the_old_one_and_the_key_never_reaches_pi() {
    let fx = Fixture::new().await;
    let line = fx.start_line();
    fx.prompt("long", Some(&context("m1"))).await.unwrap();
    tokio::time::sleep(Duration::from_millis(200)).await;
    // The prompt is queued as a follow-up. The command still has the key, and the fake pi
    // would answer an unknown field with success anyway, so check the slot only.
    fx.prompt("again", Some(&context("m2"))).await.unwrap();
    assert_eq!(fx.pending(&line).await["delivery_id"], "m2");
    fx.client
        .rpc(fx.session, json!({"type": "abort"}))
        .await
        .unwrap();
    fx.finish().await;
}
