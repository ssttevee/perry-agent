//! Tests of the extension discovery and the extension flags (WI-059). The daemon runs
//! in-process. A fake pi package, a fake `node` script and the fake pi stand in for the real
//! ones, so the tests need no Node, no network and no model.
#![cfg(feature = "client")]
#![cfg(unix)]

use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::time::Duration;

use perry_protocol::runner::LayerFile;
use perry_protocol::{ConfigScope, SessionId};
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

fn script(path: &Path, body: &str) {
    std::fs::write(path, format!("#!/bin/sh\n{body}\n")).unwrap();
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
}

/// The canned result of the fake introspection.
fn result() -> Value {
    json!({
        "extensions": [{
            "path": "/ext/index.ts", "source": "/ext", "scope": "user", "bundled": false,
            "flags": [
                {"name": "plan", "type": "boolean", "default": false},
                {"name": "label", "type": "string"},
                {"name": "model", "type": "string"}],
            "commands": [{"name": "hello", "description": "Say hello"}],
            "tools": [{"name": "greet"}],
            "settings": {"key": "myExt", "schema": {"type": "object"}}
        }],
        "packages": [
            {"source": "/ext", "scope": "user", "installed": true, "version": "0.1.0"},
            {"source": "npm:gone@1", "scope": "user", "installed": false}],
        "errors": [{"path": "/bad.ts", "error": "SyntaxError"}],
        "warnings": []
    })
}

struct Fixture {
    dir: TempDir,
    addr: std::net::SocketAddr,
    daemon: Daemon,
    serve: tokio::task::JoinHandle<()>,
}

impl Fixture {
    /// `node_body` is the shell body of the fake node program.
    async fn new(node_body: Option<&str>) -> Self {
        let dir = TempDir::new().unwrap();
        let ws = dir.path().join("ws");
        std::fs::create_dir_all(ws.join(".agent")).unwrap();
        // A fake pi package: schemas next to a pi program that runs the fake pi and logs starts.
        let pkg = dir.path().join("pkg");
        std::fs::create_dir_all(pkg.join("bin")).unwrap();
        std::fs::create_dir_all(pkg.join("schemas")).unwrap();
        std::fs::write(
            pkg.join("schemas/settings.schema.json"),
            r#"{"type":"object","properties":{"packages":{"type":"array"}}}"#,
        )
        .unwrap();
        script(
            &pkg.join("bin/pi"),
            &format!(
                "export FAKE_PI_LOG='{}'\nexec '{}' \"$@\"",
                dir.path().join("pi.log").display(),
                fake_pi().display()
            ),
        );
        std::fs::write(dir.path().join("result.json"), result().to_string()).unwrap();
        let node = dir.path().join("node");
        let body = node_body.map_or_else(
            || {
                format!(
                    "echo \"$@\" >> '{d}/node.log'\necho \"offline=$PI_OFFLINE\" >> '{d}/node.log'\nprintf 'noise\\n@@PERRY_EXTENSIONS@@\\n'\ncat '{d}/result.json'",
                    d = dir.path().display()
                )
            },
            str::to_owned,
        );
        script(&node, &body);
        let mut config = DaemonConfig::new(TOKEN, &ws);
        config.ssh_root = dir.path().join("ssh");
        config.pi_bin = pkg.join("bin/pi");
        config.node_bin = node;
        config.introspect_script = Some(dir.path().join("introspect.mjs"));
        config.discovery_timeout =
            Duration::from_secs(if node_body == Some("sleep 30") { 1 } else { 15 });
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

    fn node_runs(&self) -> usize {
        std::fs::read_to_string(self.dir.path().join("node.log")).map_or(0, |t| {
            t.lines().filter(|l| l.starts_with("offline=")).count()
        })
    }

    fn write_settings(&self, value: &Value) {
        std::fs::write(
            self.ws().join(".agent/settings.json"),
            serde_json::to_vec(value).unwrap(),
        )
        .unwrap();
    }

    /// The argument lists of the pi starts.
    fn pi_starts(&self) -> Vec<Vec<String>> {
        std::fs::read_to_string(self.dir.path().join("pi.log"))
            .unwrap_or_default()
            .lines()
            .map(|l| {
                serde_json::from_str::<Value>(l).unwrap()["args"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|a| a.as_str().unwrap().to_owned())
                    .collect()
            })
            .collect()
    }

    async fn client(&self) -> (RunnerClient, Receiver<ClientEvent>) {
        let mut c = ClientConfig::new(format!("ws://{}", self.addr), TOKEN);
        c.backoff_min = Duration::from_millis(50);
        c.backoff_max = Duration::from_millis(200);
        c.connect_timeout = Duration::from_secs(5);
        let (client, mut rx) = RunnerClient::connect(c).await.unwrap();
        assert!(matches!(
            tokio::time::timeout(Duration::from_secs(10), rx.recv())
                .await
                .unwrap()
                .unwrap(),
            ClientEvent::Connected { .. }
        ));
        (client, rx)
    }

    async fn start(&self, client: &RunnerClient) -> SessionId {
        let sid = SessionId::new();
        client
            .start_session(
                sid,
                StartSession {
                    cwd: self.ws().display().to_string(),
                    ..StartSession::default()
                },
            )
            .await
            .unwrap();
        sid
    }

    async fn finish(self) {
        self.serve.abort();
        self.daemon.shutdown().await;
    }
}

fn remote_code(r: Result<impl std::fmt::Debug, ClientError>) -> String {
    match r {
        Err(ClientError::Remote { code, .. }) => code,
        other => panic!("expected a remote error, got {other:?}"),
    }
}

#[tokio::test]
async fn discovery_runs_node_offline_and_caches_the_result() {
    let fx = Fixture::new(None).await;
    let (client, _rx) = fx.client().await;
    let cwd = fx.ws().display().to_string();
    let info = client.extensions(cwd.clone()).await.unwrap();
    assert_eq!(info.extensions.len(), 1);
    let ext = &info.extensions[0];
    assert_eq!(ext.commands[0].name, "hello");
    assert_eq!(ext.settings.as_ref().unwrap().key, "myExt");
    assert_eq!(info.packages.len(), 2);
    assert!(!info.packages[1].installed);
    assert_eq!(info.errors[0].message, "SyntaxError");
    let log = std::fs::read_to_string(fx.dir.path().join("node.log")).unwrap();
    assert!(log.contains("--max-old-space-size="), "heap limit: {log}");
    assert!(log.contains("offline=1"), "PI_OFFLINE: {log}");
    // The second call comes from the cache.
    client.extensions(cwd.clone()).await.unwrap();
    assert_eq!(fx.node_runs(), 1);
    // A layer write drops the cache.
    client
        .write_layers(vec![LayerFile {
            scope: ConfigScope::Global,
            path: "AGENTS.md".to_owned(),
            content: Some("# a".to_owned()),
        }])
        .await
        .unwrap();
    client.extensions(cwd).await.unwrap();
    assert_eq!(fx.node_runs(), 2);
    client.shutdown().await;
    fx.finish().await;
}

#[tokio::test]
async fn discovery_fails_with_a_time_limit_and_a_bad_result() {
    let fx = Fixture::new(Some("sleep 30")).await;
    let (client, _rx) = fx.client().await;
    let cwd = fx.ws().display().to_string();
    let started = std::time::Instant::now();
    assert_eq!(
        remote_code(client.extensions(cwd.clone()).await),
        "extensions_failed"
    );
    assert!(started.elapsed() < Duration::from_secs(10));
    client.shutdown().await;
    fx.finish().await;

    let fx = Fixture::new(Some("echo no result; exit 0")).await;
    let (client, _rx) = fx.client().await;
    assert_eq!(
        remote_code(client.extensions(fx.ws().display().to_string()).await),
        "extensions_failed"
    );
    client.shutdown().await;
    fx.finish().await;

    let fx = Fixture::new(Some("echo boom >&2; exit 3")).await;
    let (client, _rx) = fx.client().await;
    let r = client.extensions(fx.ws().display().to_string()).await;
    match r {
        Err(ClientError::Remote { message, .. }) => assert!(message.contains("boom"), "{message}"),
        other => panic!("{other:?}"),
    }
    client.shutdown().await;
    fx.finish().await;
}

#[tokio::test]
async fn pi_gets_only_the_flags_that_an_extension_registers() {
    let fx = Fixture::new(None).await;
    fx.write_settings(&json!({
        "perryExtensionFlags": {
            "plan": true,
            "label": "-x y",
            "unknown": true,
            "model": "evil",
            "quiet": false
        }
    }));
    let (client, _rx) = fx.client().await;
    fx.start(&client).await;
    let starts = fx.pi_starts();
    assert_eq!(starts.len(), 1);
    let args = &starts[0];
    assert!(args.contains(&"--plan".to_owned()), "{args:?}");
    assert!(args.contains(&"--label=-x y".to_owned()), "{args:?}");
    assert!(!args.iter().any(|a| a.contains("unknown")), "{args:?}");
    assert!(!args.iter().any(|a| a.contains("evil")), "{args:?}");
    assert!(!args.iter().any(|a| a.contains("quiet")), "{args:?}");
    client.shutdown().await;
    fx.finish().await;
}

#[tokio::test]
async fn a_start_without_flag_values_runs_no_discovery() {
    let fx = Fixture::new(None).await;
    fx.write_settings(&json!({"theme": "dark"}));
    let (client, _rx) = fx.client().await;
    fx.start(&client).await;
    assert_eq!(fx.node_runs(), 0);
    assert_eq!(fx.pi_starts().len(), 1);
    client.shutdown().await;
    fx.finish().await;
}

#[tokio::test]
async fn a_failed_discovery_starts_pi_without_flags_and_warns() {
    let fx = Fixture::new(Some("exit 1")).await;
    fx.write_settings(&json!({"perryExtensionFlags": {"plan": true}}));
    let (client, mut rx) = fx.client().await;
    fx.start(&client).await;
    let starts = fx.pi_starts();
    assert_eq!(starts.len(), 1, "pi starts anyway");
    assert!(
        !starts[0].iter().any(|a| a.contains("plan")),
        "{:?}",
        starts[0]
    );
    // The session has a warning (a `notify` request) in its event stream.
    let mut warned = false;
    while let Ok(Some(e)) = tokio::time::timeout(Duration::from_secs(3), rx.recv()).await {
        if let ClientEvent::SessionEvent { event, .. } = e
            && event["method"] == "notify"
            && event["notifyType"] == "warning"
        {
            assert!(
                event["message"]
                    .as_str()
                    .unwrap()
                    .contains("Extension flags were not passed"),
                "{event}"
            );
            warned = true;
            break;
        }
    }
    assert!(warned, "no warning event");
    client.shutdown().await;
    fx.finish().await;
}

#[tokio::test]
async fn a_restart_reads_the_new_flag_values() {
    let fx = Fixture::new(None).await;
    fx.write_settings(&json!({"perryExtensionFlags": {"plan": true}}));
    let (client, _rx) = fx.client().await;
    let sid = fx.start(&client).await;
    // The layers change: the flag goes away. `reload_session` restarts the idle process.
    fx.write_settings(&json!({"perryExtensionFlags": {"plan": false}}));
    client
        .write_layers(vec![LayerFile {
            scope: ConfigScope::Global,
            path: "AGENTS.md".to_owned(),
            content: Some("# b".to_owned()),
        }])
        .await
        .unwrap();
    client.reload_session(sid).await.unwrap();
    let starts = fx.pi_starts();
    assert_eq!(starts.len(), 2);
    assert!(starts[0].contains(&"--plan".to_owned()));
    assert!(
        !starts[1].iter().any(|a| a.contains("plan")),
        "{:?}",
        starts[1]
    );
    client.shutdown().await;
    fx.finish().await;
}
