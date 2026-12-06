//! Tests of the fork from a message (WI-064): the daemon runs in-process with the fake pi.
#![cfg(feature = "client")]

use std::path::{Path, PathBuf};
use std::time::Duration;

use perry_protocol::SessionId;
use perry_runner::client::{ClientConfig, ClientError, ForkSession, RunnerClient, StartSession};
use perry_runner::{Daemon, DaemonConfig};
use serde_json::{Value, json};
use tempfile::TempDir;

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

    fn env(&self, extra: &[(&str, &str)]) -> std::collections::BTreeMap<String, String> {
        let mut env: std::collections::BTreeMap<String, String> = [
            ("FAKE_PI_LOG".to_owned(), self.log().display().to_string()),
            ("FAKE_PI_REAL_ENTRIES".to_owned(), "1".to_owned()),
        ]
        .into();
        env.extend(
            extra
                .iter()
                .map(|(k, v)| ((*k).to_owned(), (*v).to_owned())),
        );
        env
    }

    /// A parent file with two turns: user `u1`, assistant `a1`, user `u2`, assistant `a2`.
    fn parent_file(&self) -> PathBuf {
        let path = self
            .sessions()
            .join("2026-01-01T00-00-00-000Z_parent.jsonl");
        let mut text = json!({"type": "session", "version": 3, "id": "parent"}).to_string();
        text.push('\n');
        for e in [
            json!({"type": "model_change", "id": "m0"}),
            user("u1", "first"),
            assistant("a1", "one"),
            user("u2", "second"),
            assistant("a2", "two"),
        ] {
            text.push_str(&format!("{e}\n"));
        }
        std::fs::write(&path, text).unwrap();
        path
    }

    fn params(&self, parent: &Path, entry: &str, extra: &[(&str, &str)]) -> ForkSession {
        ForkSession {
            cwd: self.dir.path().display().to_string(),
            parent_pi_session_file: parent.display().to_string(),
            entry_id: entry.to_owned(),
            model: None,
            env: self.env(extra),
        }
    }

    fn start_lines(&self) -> Vec<Value> {
        std::fs::read_to_string(self.log())
            .unwrap_or_default()
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect()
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

fn ids(path: &str) -> Vec<String> {
    std::fs::read_to_string(path)
        .unwrap()
        .lines()
        .map(|l| serde_json::from_str::<Value>(l).unwrap())
        .filter(|v| v["type"] != "session")
        .map(|v| v["id"].as_str().unwrap().to_owned())
        .collect()
}

fn remote_code(err: ClientError) -> String {
    match err {
        ClientError::Remote { code, .. } => code,
        other => panic!("expected a runner error, got {other}"),
    }
}

#[tokio::test]
async fn a_fork_gives_the_text_the_new_file_and_leaves_the_parent_alone() {
    let fx = Fixture::new().await;
    let parent = fx.parent_file();
    let before = std::fs::read(&parent).unwrap();
    let sid = SessionId::new();
    let forked = fx
        .client
        .fork_session(sid, fx.params(&parent, "u2", &[]))
        .await
        .unwrap();
    assert_eq!(forked.text, "second");
    let file = forked.pi_session_file.unwrap();
    assert_ne!(Path::new(&file), parent.as_path());
    assert!(file.starts_with(fx.sessions().to_str().unwrap()), "{file}");
    // The new file ends before the chosen message.
    assert_eq!(ids(&file), ["m0", "u1", "a1"]);
    assert_eq!(std::fs::read(&parent).unwrap(), before);
    assert!(forked.pi_session_id.is_some());
    assert!(forked.epoch.is_some());
    // pi started on the parent file, with no `--fork` flag.
    let lines = fx.start_lines();
    assert_eq!(lines.len(), 1);
    let args = lines[0]["args"].as_array().unwrap();
    assert!(args.contains(&json!("--session")));
    assert!(args.contains(&json!(parent.display().to_string())));
    assert!(!args.contains(&json!("--fork")));
    assert!(!args.contains(&json!("--session-id")));
    // The process of the new session answers. A stop and a start resume the NEW file.
    let state = fx
        .client
        .rpc(sid, json!({"type": "get_state"}))
        .await
        .unwrap();
    assert_eq!(state["data"]["sessionFile"], json!(file));
    fx.client.stop_session(sid).await.unwrap();
    let resumed = fx
        .client
        .start_session(
            sid,
            StartSession {
                cwd: fx.dir.path().display().to_string(),
                pi_session_file: Some(file.clone()),
                env: fx.env(&[]),
                ..StartSession::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(resumed.pi_session_file.as_deref(), Some(file.as_str()));
    fx.finish().await;
}

#[tokio::test]
async fn the_first_message_can_be_forked_too() {
    let fx = Fixture::new().await;
    let parent = fx.parent_file();
    let forked = fx
        .client
        .fork_session(SessionId::new(), fx.params(&parent, "u1", &[]))
        .await
        .unwrap();
    assert_eq!(forked.text, "first");
    assert_eq!(ids(&forked.pi_session_file.unwrap()), ["m0"]);
    fx.finish().await;
}

#[tokio::test]
async fn a_cancel_by_an_extension_leaves_no_process_and_no_session() {
    let fx = Fixture::new().await;
    let parent = fx.parent_file();
    let sid = SessionId::new();
    let err = fx
        .client
        .fork_session(sid, fx.params(&parent, "u2", &[("FAKE_PI_FORK", "cancel")]))
        .await
        .unwrap_err();
    assert_eq!(remote_code(err), "fork_cancelled");
    // The runner forgot the session.
    let err = fx
        .client
        .rpc(sid, json!({"type": "get_state"}))
        .await
        .unwrap_err();
    assert_eq!(remote_code(err), "unknown_session");
    // The same id can fork again.
    let forked = fx
        .client
        .fork_session(sid, fx.params(&parent, "u2", &[]))
        .await
        .unwrap();
    assert_eq!(forked.text, "second");
    fx.finish().await;
}

#[tokio::test]
async fn an_entry_that_pi_does_not_accept_is_an_error() {
    let fx = Fixture::new().await;
    let parent = fx.parent_file();
    for entry in ["a1", "nope", "m0"] {
        let sid = SessionId::new();
        let err = fx
            .client
            .fork_session(sid, fx.params(&parent, entry, &[]))
            .await
            .unwrap_err();
        assert_eq!(remote_code(err), "invalid_input", "{entry}");
        let err = fx
            .client
            .rpc(sid, json!({"type": "get_state"}))
            .await
            .unwrap_err();
        assert_eq!(remote_code(err), "unknown_session", "{entry}");
    }
    fx.finish().await;
}

#[tokio::test]
async fn the_parent_file_must_exist_and_be_in_the_session_directory() {
    let fx = Fixture::new().await;
    let sid = SessionId::new();
    let missing = fx.sessions().join("missing.jsonl");
    let err = fx
        .client
        .fork_session(sid, fx.params(&missing, "u1", &[]))
        .await
        .unwrap_err();
    assert_eq!(remote_code(err), "not_found");
    let outside = fx.dir.path().join("outside.jsonl");
    std::fs::write(&outside, "").unwrap();
    let err = fx
        .client
        .fork_session(sid, fx.params(&outside, "u1", &[]))
        .await
        .unwrap_err();
    assert_eq!(remote_code(err), "invalid_input");
    let dotdot = fx.sessions().join("../outside.jsonl");
    let err = fx
        .client
        .fork_session(sid, fx.params(&dotdot, "u1", &[]))
        .await
        .unwrap_err();
    assert_eq!(remote_code(err), "invalid_input");
    assert!(fx.start_lines().is_empty(), "no pi process was started");
    fx.finish().await;
}
