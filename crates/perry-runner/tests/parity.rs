//! Tests of the pi parity features (WI-060): commands, stats, compaction, bash, queue clear,
//! export and reload. The daemon runs in-process with the fake pi.
#![cfg(feature = "client")]

use std::path::{Path, PathBuf};
use std::time::Duration;

use perry_protocol::runner::LayerFile;
use perry_protocol::{CommandSource, ConfigScope, SessionId, SessionStats};
use perry_runner::client::{ClientConfig, ClientError, ClientEvent, RunnerClient, StartSession};
use perry_runner::{Daemon, DaemonConfig};
use serde_json::{Value, json};
use tempfile::TempDir;
use tokio::sync::mpsc::Receiver;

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
        let dir = TempDir::new().unwrap();
        let ws = dir.path().join("ws");
        std::fs::create_dir_all(&ws).unwrap();
        let mut config = DaemonConfig::new(TOKEN, &ws);
        config.ssh_root = dir.path().join("ssh");
        config.pi_bin = fake_pi();
        config.supervisor.stop_grace = Duration::from_secs(2);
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

    async fn client(&self) -> (RunnerClient, Receiver<ClientEvent>) {
        let mut c = ClientConfig::new(format!("ws://{}", self.addr), TOKEN);
        c.backoff_min = Duration::from_millis(50);
        c.backoff_max = Duration::from_millis(200);
        c.connect_timeout = Duration::from_secs(5);
        let (client, mut rx) = RunnerClient::connect(c).await.unwrap();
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

fn event_of(e: &ClientEvent) -> Option<&Value> {
    match e {
        ClientEvent::SessionEvent { event, .. } => Some(event),
        _ => None,
    }
}

fn is_type(e: &ClientEvent, kind: &str) -> bool {
    event_of(e).is_some_and(|v| v["type"] == kind)
}

async fn start(client: &RunnerClient, cwd: &Path, env: &[(&str, &str)]) -> SessionId {
    let sid = SessionId::new();
    client
        .start_session(
            sid,
            StartSession {
                cwd: cwd.display().to_string(),
                env: env
                    .iter()
                    .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
                    .collect(),
                ..StartSession::default()
            },
        )
        .await
        .unwrap();
    sid
}

fn remote_code(r: Result<impl std::fmt::Debug, ClientError>) -> String {
    match r {
        Err(ClientError::Remote { code, .. }) => code,
        other => panic!("expected a remote error, got {other:?}"),
    }
}

#[tokio::test]
async fn commands_come_from_a_short_process_and_are_cached() {
    let fx = Fixture::new().await;
    let (client, _rx) = fx.client().await;
    let cwd = fx.ws().display().to_string();
    let commands = client.commands(cwd.clone()).await.unwrap();
    let view: Vec<_> = commands
        .iter()
        .map(|c| (c.name.as_str(), c.source))
        .collect();
    assert_eq!(
        view,
        [
            ("review", CommandSource::Prompt),
            ("skill:docs", CommandSource::Skill),
            ("mcp", CommandSource::Builtin),
        ]
    );
    assert_eq!(commands[0].description.as_deref(), Some("Review the diff"));
    // A layer change drops the cache and the next call still works.
    client
        .write_layers(vec![LayerFile {
            scope: ConfigScope::Global,
            path: "AGENTS.md".to_owned(),
            content: Some("# a".to_owned()),
        }])
        .await
        .unwrap();
    assert_eq!(client.commands(cwd).await.unwrap().len(), 3);
    client.shutdown().await;
    fx.finish().await;
}

#[tokio::test]
async fn stats_event_follows_the_settled_turn() {
    let fx = Fixture::new().await;
    let (client, mut rx) = fx.client().await;
    let sid = start(&client, &fx.ws(), &[("FAKE_PI_STATS", "1")]).await;
    client
        .rpc(sid, json!({"type": "prompt", "message": "hi"}))
        .await
        .unwrap();
    let events = until(&mut rx, |e| is_type(e, "stats")).await;
    let settled = events.iter().position(|e| is_type(e, "agent_settled"));
    assert!(
        settled.is_some(),
        "the stats event comes after agent_settled"
    );
    let stats: SessionStats =
        serde_json::from_value(event_of(events.last().unwrap()).unwrap().clone()).unwrap();
    assert_eq!(stats.tokens.total, 5);
    assert_eq!(stats.context_percent, Some(0.5));
    assert_eq!(stats.context_window, Some(1000));
    client.shutdown().await;
    fx.finish().await;
}

#[tokio::test]
async fn stats_event_keeps_a_null_percent_missing() {
    let fx = Fixture::new().await;
    let (client, mut rx) = fx.client().await;
    let sid = start(&client, &fx.ws(), &[("FAKE_PI_STATS", "null")]).await;
    client
        .rpc(sid, json!({"type": "prompt", "message": "hi"}))
        .await
        .unwrap();
    let events = until(&mut rx, |e| is_type(e, "stats")).await;
    let event = event_of(events.last().unwrap()).unwrap();
    assert!(event.get("context_percent").is_none());
    assert_eq!(event["context_window"], 1000);
    client.shutdown().await;
    fx.finish().await;
}

#[tokio::test]
async fn no_stats_event_when_pi_cannot_answer() {
    let fx = Fixture::new().await;
    let (client, mut rx) = fx.client().await;
    let sid = start(&client, &fx.ws(), &[]).await;
    client
        .rpc(sid, json!({"type": "prompt", "message": "hi"}))
        .await
        .unwrap();
    until(&mut rx, |e| is_type(e, "agent_settled")).await;
    // A second turn proves that the session still works.
    client
        .rpc(sid, json!({"type": "prompt", "message": "again"}))
        .await
        .unwrap();
    let events = until(&mut rx, |e| is_type(e, "agent_settled")).await;
    assert!(!events.iter().any(|e| is_type(e, "stats")));
    client.shutdown().await;
    fx.finish().await;
}

#[tokio::test]
async fn compaction_bash_and_retry_commands_reach_pi() {
    let fx = Fixture::new().await;
    let (client, mut rx) = fx.client().await;
    let sid = start(&client, &fx.ws(), &[]).await;
    let r = client
        .rpc(
            sid,
            json!({"type": "compact", "customInstructions": "short"}),
        )
        .await
        .unwrap();
    assert_eq!(r["data"]["summary"], "summary:short");
    let events = until(&mut rx, |e| is_type(e, "compaction_end")).await;
    assert!(events.iter().any(|e| is_type(e, "compaction_start")));

    let r = client
        .rpc(
            sid,
            json!({"type": "bash", "command": "ls", "excludeFromContext": true}),
        )
        .await
        .unwrap();
    assert_eq!(r["data"]["output"], "ran ls\n");
    assert_eq!(r["data"]["excludeFromContext"], true);
    let events = until(&mut rx, |e| is_type(e, "bash_execution_update")).await;
    assert_eq!(
        event_of(events.last().unwrap()).unwrap()["delta"],
        "ran ls\n"
    );

    // `abort_bash` and `abort_retry` need a running process: they do not start one.
    assert_eq!(
        client
            .rpc(sid, json!({"type": "abort_bash"}))
            .await
            .unwrap()["success"],
        true
    );
    assert_eq!(
        client
            .rpc(sid, json!({"type": "abort_retry"}))
            .await
            .unwrap()["success"],
        true
    );
    client.shutdown().await;
    fx.finish().await;
}

#[tokio::test]
async fn clear_queue_returns_the_texts() {
    let fx = Fixture::new().await;
    let (client, mut rx) = fx.client().await;
    let sid = start(&client, &fx.ws(), &[]).await;
    client
        .rpc(sid, json!({"type": "prompt", "message": "long"}))
        .await
        .unwrap();
    for (text, how) in [("one", "steer"), ("two", "followUp")] {
        client
            .rpc(
                sid,
                json!({"type": "prompt", "message": text, "streamingBehavior": how}),
            )
            .await
            .unwrap();
    }
    let r = client
        .rpc(sid, json!({"type": "clear_queue"}))
        .await
        .unwrap();
    assert_eq!(r["data"], json!({"steering": ["one"], "followUp": ["two"]}));
    let events = until(&mut rx, |e| {
        event_of(e).is_some_and(|v| v["type"] == "queue_update" && v["steering"] == json!([]))
    })
    .await;
    assert!(!events.is_empty());
    client.rpc(sid, json!({"type": "abort"})).await.unwrap();
    client.shutdown().await;
    fx.finish().await;
}

#[tokio::test]
async fn export_is_written_by_pi_and_read_by_the_runner() {
    let fx = Fixture::new().await;
    let (client, _rx) = fx.client().await;
    let sid = start(&client, &fx.ws(), &[]).await;
    assert_eq!(remote_code(client.read_export(sid).await), "not_found");
    let path = fx.ws().join(".perry/exports").join(format!("{sid}.html"));
    let r = client
        .rpc(
            sid,
            json!({"type": "export_html", "outputPath": path.display().to_string()}),
        )
        .await
        .unwrap();
    assert_eq!(r["success"], true, "the runner made the export directory");
    assert_eq!(
        client.read_export(sid).await.unwrap(),
        "<html>export</html>"
    );
    client.shutdown().await;
    fx.finish().await;
}

#[tokio::test]
async fn reload_restarts_an_idle_process_on_the_same_file() {
    let fx = Fixture::new().await;
    let (client, mut rx) = fx.client().await;
    let started = client_start(&client, &fx).await;
    let (sid, file) = started;
    client.reload_session(sid).await.unwrap();
    let events = until(&mut rx, |e| is_type(e, "perry_session_reloaded")).await;
    assert!(events.iter().any(|e| is_type(e, "perry_session_stopped")));
    // The new process uses the same session file.
    let state = client.rpc(sid, json!({"type": "get_state"})).await.unwrap();
    assert_eq!(state["data"]["sessionFile"], json!(file));
    client.shutdown().await;
    fx.finish().await;
}

async fn client_start(client: &RunnerClient, fx: &Fixture) -> (SessionId, String) {
    let sid = SessionId::new();
    let started = client
        .start_session(
            sid,
            StartSession {
                cwd: fx.ws().display().to_string(),
                ..StartSession::default()
            },
        )
        .await
        .unwrap();
    (sid, started.pi_session_file.expect("a session file"))
}

#[tokio::test]
async fn reload_is_busy_while_the_agent_runs() {
    let fx = Fixture::new().await;
    let (client, mut rx) = fx.client().await;
    let sid = start(&client, &fx.ws(), &[]).await;
    client
        .rpc(sid, json!({"type": "prompt", "message": "long"}))
        .await
        .unwrap();
    until(&mut rx, |e| is_type(e, "agent_start")).await;
    assert_eq!(remote_code(client.reload_session(sid).await), "busy");
    client.rpc(sid, json!({"type": "abort"})).await.unwrap();
    until(&mut rx, |e| is_type(e, "agent_settled")).await;
    client.reload_session(sid).await.unwrap();
    client.shutdown().await;
    fx.finish().await;
}

#[tokio::test]
async fn reload_of_an_unknown_session_is_an_error() {
    let fx = Fixture::new().await;
    let (client, _rx) = fx.client().await;
    assert_eq!(
        remote_code(client.reload_session(SessionId::new()).await),
        "unknown_session"
    );
    client.shutdown().await;
    fx.finish().await;
}

#[tokio::test]
async fn a_long_bash_does_not_block_abort_bash() {
    let fx = Fixture::new().await;
    let (client, _rx) = fx.client().await;
    let sid = start(&client, &fx.ws(), &[]).await;
    let bash = {
        let client = client.clone();
        tokio::spawn(async move {
            client
                .rpc(sid, json!({"type": "bash", "command": "hang"}))
                .await
        })
    };
    tokio::time::sleep(Duration::from_millis(200)).await;
    let r = client
        .rpc(sid, json!({"type": "abort_bash"}))
        .await
        .unwrap();
    assert_eq!(r["success"], true);
    let done = bash.await.unwrap().unwrap();
    assert_eq!(done["data"]["cancelled"], true);
    client.shutdown().await;
    fx.finish().await;
}

#[tokio::test]
async fn a_running_bash_blocks_reload_and_abort_bash_reaches_it() {
    let fx = Fixture::new().await;
    let (client, _rx) = fx.client().await;
    let sid = start(&client, &fx.ws(), &[]).await;
    let bash = {
        let client = client.clone();
        tokio::spawn(async move {
            client
                .rpc(sid, json!({"type": "bash", "command": "hang"}))
                .await
        })
    };
    tokio::time::sleep(Duration::from_millis(200)).await;
    // The bash command counts as in flight: the process is not idle.
    assert_eq!(remote_code(client.reload_session(sid).await), "busy");
    client
        .rpc(sid, json!({"type": "abort_bash"}))
        .await
        .unwrap();
    assert_eq!(bash.await.unwrap().unwrap()["data"]["cancelled"], true);
    client.reload_session(sid).await.unwrap();
    client.shutdown().await;
    fx.finish().await;
}
