//! Integration tests of the full app (`perry_server::app`).
//!
//! The tests run the real router, the dev-mode auth layer, the real runner pool and an
//! in-process runner daemon with the fake pi. Only Docker is replaced: `FakeHost` starts
//! a daemon on 127.0.0.1 instead of a container. No network (except 127.0.0.1), no LLM key.

use std::collections::HashMap;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use futures_util::{SinkExt, StreamExt};
use perry_protocol::SessionId;
use perry_protocol::client_ws::{ClientMsg, ResyncStatus, ServerMsg};
use perry_runner::{Daemon, DaemonConfig};
use perry_server::app::{
    self, App, AppDeps, HostError, RunnerConnectHook, StopListener, WorkspaceHost,
};
use perry_server::config::ServerConfig;
use perry_server::db::{Db, SecretsKey};
use perry_server::docker::RunnerEndpoint;
use perry_server::proxy::UpstreamResolver;
use reqwest::{Method, StatusCode};
use serde_json::{Value, json};
use tempfile::TempDir;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;

const TOKEN: &str = "app-test-token";

/// The path of the fake pi example. It is built with `cargo test --workspace`. For a single
/// package run, the function builds it.
fn fake_pi() -> PathBuf {
    // The example is in target/debug/examples. The test program is in target/debug/deps, or
    // deeper in target/debug/build with the build layout of newer cargo versions.
    let exe = std::env::current_exe().unwrap();
    let name = format!("fake_pi{}", std::env::consts::EXE_SUFFIX);
    let find = || {
        exe.ancestors()
            .map(|dir| dir.join("examples").join(&name))
            .find(|path| path.exists())
    };
    if let Some(path) = find() {
        return path;
    }
    let cargo = std::env::var("CARGO").unwrap_or_else(|_| "cargo".to_owned());
    let status = std::process::Command::new(cargo)
        .args(["build", "-p", "perry-runner", "--example", "fake_pi"])
        .status()
        .expect("cannot run cargo");
    assert!(status.success(), "cannot build the fake pi");
    find().unwrap_or_else(|| panic!("fake pi not found near {}", exe.display()))
}

struct Running {
    addr: SocketAddr,
    daemon: Daemon,
    serve: tokio::task::JoinHandle<()>,
}

/// A TCP forwarder in front of a daemon. `cut` ends all open connections. The accept loop
/// stays, so the client can connect again. (A daemon keeps its connections when it stops.)
struct Forwarder {
    addr: SocketAddr,
    conns: Arc<Mutex<Vec<tokio::task::JoinHandle<()>>>>,
    /// While set, the forwarder drops each new connection at once.
    paused: Arc<std::sync::atomic::AtomicBool>,
}

impl Forwarder {
    async fn start(target: SocketAddr) -> Self {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let conns: Arc<Mutex<Vec<tokio::task::JoinHandle<()>>>> = Arc::default();
        let list = conns.clone();
        let paused: Arc<std::sync::atomic::AtomicBool> = Arc::default();
        let pause = paused.clone();
        tokio::spawn(async move {
            while let Ok((mut inbound, _)) = listener.accept().await {
                if pause.load(std::sync::atomic::Ordering::SeqCst) {
                    continue;
                }
                let task = tokio::spawn(async move {
                    if let Ok(mut outbound) = tokio::net::TcpStream::connect(target).await {
                        let _ = tokio::io::copy_bidirectional(&mut inbound, &mut outbound).await;
                    }
                });
                list.lock().unwrap().push(task);
            }
        });
        Self {
            addr,
            conns,
            paused,
        }
    }

    fn pause(&self, paused: bool) {
        self.paused
            .store(paused, std::sync::atomic::Ordering::SeqCst);
    }

    fn cut(&self) {
        for task in self.conns.lock().unwrap().drain(..) {
            task.abort();
        }
    }
}

/// A host that runs one in-process runner daemon for each workspace.
struct FakeHost {
    ws_root: PathBuf,
    running: Mutex<HashMap<String, Running>>,
    log: Mutex<Vec<String>>,
    initial: Mutex<Vec<String>>,
    listener: Mutex<Option<StopListener>>,
    /// Set to put a forwarder between the client and each daemon.
    forward: std::sync::atomic::AtomicBool,
    forwarders: Mutex<HashMap<String, Arc<Forwarder>>>,
    /// The number of live activity guards.
    guards: Arc<std::sync::atomic::AtomicUsize>,
    /// The number of guards that the host gave out, live or not.
    acquired: std::sync::atomic::AtomicUsize,
    /// What `runner_image_outdated` answers. `recreate` sets it to `Some(false)`.
    outdated: Mutex<Option<bool>>,
    /// The address of a daemon that `kill` stopped, until `recover` starts it again.
    dead: Mutex<HashMap<String, SocketAddr>>,
    /// The number of `recover` calls that fail before one works.
    recover_failures: std::sync::atomic::AtomicUsize,
}

struct HeldGuard(Arc<std::sync::atomic::AtomicUsize>);

impl Drop for HeldGuard {
    fn drop(&mut self) {
        self.0.fetch_sub(1, std::sync::atomic::Ordering::SeqCst);
    }
}

impl FakeHost {
    fn new(ws_root: PathBuf) -> Arc<Self> {
        Arc::new(Self {
            ws_root,
            running: Mutex::new(HashMap::new()),
            log: Mutex::new(Vec::new()),
            initial: Mutex::new(Vec::new()),
            listener: Mutex::new(None),
            forward: std::sync::atomic::AtomicBool::new(false),
            forwarders: Mutex::new(HashMap::new()),
            guards: Arc::default(),
            acquired: Default::default(),
            outdated: Mutex::new(None),
            dead: Mutex::new(HashMap::new()),
            recover_failures: Default::default(),
        })
    }

    fn log(&self) -> Vec<String> {
        self.log.lock().unwrap().clone()
    }

    async fn start(&self, id: &str, bind: SocketAddr) {
        let mut config = DaemonConfig::new(TOKEN, &self.ws_root);
        config.ssh_root = self.ws_root.join("ssh");
        config.pi_bin = fake_pi();
        config.supervisor.stop_grace = Duration::from_secs(2);
        let mut listener = tokio::net::TcpListener::bind(bind).await;
        for _ in 0..50 {
            if listener.is_ok() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
            listener = tokio::net::TcpListener::bind(bind).await;
        }
        let listener = listener.unwrap();
        let addr = listener.local_addr().unwrap();
        let daemon = Daemon::new(config);
        let d = daemon.clone();
        let serve = tokio::spawn(async move {
            let _ = d.serve(listener).await;
        });
        self.running.lock().unwrap().insert(
            id.to_owned(),
            Running {
                addr,
                daemon,
                serve,
            },
        );
    }

    async fn halt(&self, id: &str) {
        let running = self.running.lock().unwrap().remove(id);
        if let Some(r) = running {
            r.serve.abort();
            r.daemon.shutdown().await;
            // Wait for the accept loop to end so that the port is free.
            let _ = r.serve.await;
        }
    }

    /// Stop the daemon like `docker kill`: nobody starts it again, except `recover`.
    async fn kill(&self, id: &str) {
        let addr = self.running.lock().unwrap().get(id).unwrap().addr;
        self.halt(id).await;
        self.dead.lock().unwrap().insert(id.to_owned(), addr);
        if let Some(f) = self.forwarders.lock().unwrap().get(id) {
            f.cut();
        }
    }

    /// Stop the daemon and start a new one on the same address. The new one has no sessions.
    async fn restart(&self, id: &str) {
        let addr = self.running.lock().unwrap().get(id).unwrap().addr;
        self.halt(id).await;
        self.start(id, addr).await;
    }

    /// Restart the runner like a container restart: the connection ends first, and no client
    /// reaches the old daemon again. So the client never sees the exit of the agent process
    /// from the old daemon. It sees a new daemon with no sessions.
    async fn restart_cut(&self, id: &str) {
        let forwarder = self.forwarders.lock().unwrap().get(id).cloned();
        if let Some(f) = &forwarder {
            f.pause(true);
            f.cut();
        }
        self.restart(id).await;
        if let Some(f) = &forwarder {
            f.pause(false);
        }
    }
}

#[async_trait]
impl WorkspaceHost for FakeHost {
    async fn ensure_running(&self, id: &str) -> Result<RunnerEndpoint, HostError> {
        self.log.lock().unwrap().push(format!("ensure {id}"));
        if !self.running.lock().unwrap().contains_key(id) {
            self.start(id, "127.0.0.1:0".parse().unwrap()).await;
        }
        let mut addr = self.running.lock().unwrap().get(id).unwrap().addr;
        if self.forward.load(std::sync::atomic::Ordering::SeqCst) {
            let existing = self.forwarders.lock().unwrap().get(id).cloned();
            let forwarder = match existing {
                Some(f) => f,
                None => {
                    let f = Arc::new(Forwarder::start(addr).await);
                    self.forwarders
                        .lock()
                        .unwrap()
                        .insert(id.to_owned(), f.clone());
                    f
                }
            };
            addr = forwarder.addr;
        }
        Ok(RunnerEndpoint {
            url: format!("ws://{addr}"),
            token: TOKEN.to_owned(),
        })
    }

    async fn stop(&self, id: &str) -> Result<(), HostError> {
        self.log.lock().unwrap().push(format!("stop {id}"));
        self.halt(id).await;
        Ok(())
    }

    async fn remove(&self, id: &str) -> Result<(), HostError> {
        self.log.lock().unwrap().push(format!("remove {id}"));
        self.halt(id).await;
        Ok(())
    }

    async fn recreate(&self, id: &str) -> Result<(), HostError> {
        self.log.lock().unwrap().push(format!("recreate {id}"));
        self.halt(id).await;
        // The new daemon has a new address. A forwarder of the old one must not stay.
        if let Some(f) = self.forwarders.lock().unwrap().remove(id) {
            f.cut();
        }
        self.start(id, "127.0.0.1:0".parse().unwrap()).await;
        *self.outdated.lock().unwrap() = Some(false);
        Ok(())
    }

    async fn runner_image_outdated(&self, _id: &str) -> Option<bool> {
        *self.outdated.lock().unwrap()
    }

    async fn running_workspaces(&self) -> Vec<String> {
        self.running.lock().unwrap().keys().cloned().collect()
    }

    async fn recover(&self, id: &str) -> Result<bool, HostError> {
        // Only a killed daemon is dead. A stop or an archive is not.
        let Some(addr) = self.dead.lock().unwrap().get(id).copied() else {
            return Ok(false);
        };
        self.log.lock().unwrap().push(format!("recover {id}"));
        let failing = self
            .recover_failures
            .load(std::sync::atomic::Ordering::SeqCst);
        if failing > 0 {
            self.recover_failures
                .store(failing - 1, std::sync::atomic::Ordering::SeqCst);
            return Err(HostError("cannot start".to_owned()));
        }
        self.dead.lock().unwrap().remove(id);
        self.start(id, addr).await;
        Ok(true)
    }

    fn recover_backoff(&self) -> Vec<Duration> {
        vec![Duration::from_millis(50)]
    }

    fn set_stop_listener(&self, listener: StopListener) {
        *self.listener.lock().unwrap() = Some(listener);
    }

    fn activity_guard(&self, _id: &str) -> Option<Box<dyn std::any::Any + Send + Sync>> {
        self.acquired
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        self.guards
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        Some(Box::new(HeldGuard(self.guards.clone())))
    }

    async fn startup(&self) -> Result<Vec<String>, HostError> {
        self.log.lock().unwrap().push("startup".to_owned());
        Ok(self.initial.lock().unwrap().clone())
    }
}

struct Server {
    app: App,
    host: Arc<FakeHost>,
    addr: SocketAddr,
    http: reqwest::Client,
    _dir: TempDir,
}

fn config(dir: &TempDir, ws_root: &std::path::Path) -> ServerConfig {
    config_with(dir, ws_root, "")
}

/// `extra` is more TOML text (sections like `[proxy]`).
fn config_with(dir: &TempDir, ws_root: &std::path::Path, extra: &str) -> ServerConfig {
    let key = dir.path().join("key");
    std::fs::write(&key, "00".repeat(32)).unwrap();
    let text = format!(
        r#"
listen = "127.0.0.1:0"
base_url = "http://127.0.0.1:8080"
data_dir = "{data}"
secrets_key_file = "{key}"

[api]
ws_root = "{root}"

[auth]
mode = "dev"

{extra}
"#,
        data = dir.path().join("data").display(),
        key = key.display(),
        root = ws_root.display(),
        extra = extra,
    );
    toml::from_str(&text).unwrap()
}

impl Server {
    async fn new() -> Self {
        Self::with_db(None, |_| {}).await
    }

    /// Start the app. `db` is an existing database (for a restart test).
    async fn with_db(db: Option<(Db, TempDir)>, setup: impl FnOnce(&FakeHost)) -> Self {
        let (db, dir) = match db {
            Some(pair) => pair,
            None => {
                let db = Db::open_memory(SecretsKey::from_slice(&[7u8; 32]).unwrap())
                    .await
                    .unwrap();
                db.migrate().await.unwrap();
                (db, TempDir::new().unwrap())
            }
        };
        let ws_root = dir.path().join("ws");
        std::fs::create_dir_all(&ws_root).unwrap();
        let host = FakeHost::new(ws_root.clone());
        setup(&host);
        let config = config(&dir, &ws_root);
        let deps = AppDeps {
            host: host.clone(),
            client_tweak: Some(Arc::new(|c| {
                c.backoff_min = Duration::from_millis(50);
                c.backoff_max = Duration::from_millis(200);
                c.connect_timeout = Duration::from_secs(5);
            })),
            on_runner_connected: None,
            proxy_resolver: None,
        };
        let app = app::build(&config, db, deps).await.unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let router = app.router.clone();
        tokio::spawn(async move {
            let _ = axum::serve(
                listener,
                router.into_make_service_with_connect_info::<SocketAddr>(),
            )
            .await;
        });
        Self {
            app,
            host,
            addr,
            http: reqwest::Client::new(),
            _dir: dir,
        }
    }

    /// Start the app with more config text and a proxy resolver.
    async fn with_options(extra: &str, resolver: Option<Arc<dyn UpstreamResolver>>) -> Self {
        let dir = TempDir::new().unwrap();
        let db = Db::open_memory(SecretsKey::from_slice(&[7u8; 32]).unwrap())
            .await
            .unwrap();
        db.migrate().await.unwrap();
        let ws_root = dir.path().join("ws");
        std::fs::create_dir_all(&ws_root).unwrap();
        let host = FakeHost::new(ws_root.clone());
        let deps = AppDeps {
            host: host.clone(),
            client_tweak: Some(Arc::new(|c| {
                c.backoff_min = Duration::from_millis(50);
                c.backoff_max = Duration::from_millis(200);
                c.connect_timeout = Duration::from_secs(5);
            })),
            on_runner_connected: None,
            proxy_resolver: resolver,
        };
        let app = app::build(&config_with(&dir, &ws_root, extra), db, deps)
            .await
            .unwrap();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let router = app.router.clone();
        tokio::spawn(async move {
            let _ = axum::serve(
                listener,
                router.into_make_service_with_connect_info::<SocketAddr>(),
            )
            .await;
        });
        Self {
            app,
            host,
            addr,
            http: reqwest::Client::new(),
            _dir: dir,
        }
    }

    async fn call(
        &self,
        user: Option<&str>,
        method: Method,
        path: &str,
        body: Option<Value>,
    ) -> (StatusCode, Value) {
        let mut req = self
            .http
            .request(method, format!("http://{}/api/v1{path}", self.addr));
        if let Some(user) = user {
            req = req.header("x-perry-dev-user", user);
        }
        if let Some(body) = body {
            req = req.json(&body);
        }
        let resp = req.send().await.unwrap();
        let status = resp.status();
        let text = resp.text().await.unwrap();
        (
            status,
            serde_json::from_str(&text).unwrap_or(Value::String(text)),
        )
    }

    async fn post(&self, user: &str, path: &str, body: Value) -> (StatusCode, Value) {
        self.call(Some(user), Method::POST, path, Some(body)).await
    }

    async fn get(&self, user: &str, path: &str) -> (StatusCode, Value) {
        self.call(Some(user), Method::GET, path, None).await
    }

    async fn patch(&self, user: &str, path: &str, body: Value) -> (StatusCode, Value) {
        self.call(Some(user), Method::PATCH, path, Some(body)).await
    }

    async fn ws(&self, user: &str) -> Ws {
        let mut req = format!("ws://{}/api/v1/ws", self.addr)
            .into_client_request()
            .unwrap();
        req.headers_mut()
            .insert("x-perry-dev-user", user.parse().unwrap());
        let (stream, _) = tokio_tungstenite::connect_async(req).await.unwrap();
        Ws(stream)
    }

    async fn workspace(&self, user: &str, slug: &str) -> String {
        let (st, v) = self
            .post(user, "/workspaces", json!({"slug": slug, "name": slug}))
            .await;
        assert_eq!(st, StatusCode::CREATED, "{v}");
        v["id"].as_str().unwrap().to_owned()
    }

    async fn project(&self, user: &str, ws: &str, slug: &str) -> String {
        let (st, v) = self
            .post(
                user,
                &format!("/workspaces/{ws}/projects"),
                json!({"slug": slug, "name": slug}),
            )
            .await;
        assert_eq!(st, StatusCode::CREATED, "{v}");
        v["id"].as_str().unwrap().to_owned()
    }

    async fn session(&self, user: &str, project: &str, body: Value) -> Value {
        let (st, v) = self
            .post(user, &format!("/projects/{project}/sessions"), body)
            .await;
        assert_eq!(st, StatusCode::CREATED, "{v}");
        v
    }

    /// Wait until the session has a status.
    async fn wait_status(&self, user: &str, session: &str, status: &str) -> Value {
        for _ in 0..100 {
            let (_, v) = self.get(user, &format!("/sessions/{session}")).await;
            if v["status"] == status {
                return v;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        let (_, v) = self.get(user, &format!("/sessions/{session}")).await;
        panic!("session did not reach {status}: {v}");
    }
}

struct Ws(
    tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>>,
);

impl Ws {
    async fn send(&mut self, msg: ClientMsg) {
        self.0
            .send(Message::Text(serde_json::to_string(&msg).unwrap().into()))
            .await
            .unwrap();
    }

    async fn next(&mut self) -> ServerMsg {
        loop {
            let frame = tokio::time::timeout(Duration::from_secs(10), self.0.next())
                .await
                .expect("timeout while waiting for a WebSocket message")
                .expect("WebSocket closed")
                .unwrap();
            if let Message::Text(t) = frame {
                return serde_json::from_str(t.as_str()).unwrap();
            }
        }
    }

    async fn subscribe(&mut self, topics: &[String]) {
        self.send(ClientMsg::Subscribe {
            topics: topics.iter().map(|t| t.parse().unwrap()).collect(),
        })
        .await;
        self.send(ClientMsg::Ping).await;
        loop {
            match self.next().await {
                ServerMsg::Pong => return,
                ServerMsg::Error { code, message } => panic!("{code}: {message}"),
                _ => {}
            }
        }
    }

    /// Read messages until one matches. Returns all messages up to and including it.
    async fn until(&mut self, pred: impl Fn(&ServerMsg) -> bool) -> Vec<ServerMsg> {
        let mut all = Vec::new();
        loop {
            let msg = self.next().await;
            let done = pred(&msg);
            all.push(msg);
            if done {
                return all;
            }
        }
    }
}

fn event_type(m: &ServerMsg) -> Option<&str> {
    match m {
        ServerMsg::SessionEvent { event, .. } => event["type"].as_str(),
        _ => None,
    }
}

fn seqs(msgs: &[ServerMsg]) -> Vec<u64> {
    msgs.iter()
        .filter_map(|m| match m {
            ServerMsg::SessionEvent { seq, .. } => Some(*seq),
            _ => None,
        })
        .collect()
}

#[tokio::test]
async fn routes_are_behind_the_auth_layer_and_errors_are_json() {
    let s = Server::new().await;
    // The version is public.
    let (st, v) = s.call(None, Method::GET, "/version", None).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(v["service"], "perry");
    // Every other route family needs credentials, also the WebSocket.
    for (method, path) in [
        (Method::GET, "/workspaces"),
        (Method::POST, "/workspaces"),
        (
            Method::GET,
            "/workspaces/018f0000-0000-7000-8000-000000000000",
        ),
        (
            Method::GET,
            "/projects/018f0000-0000-7000-8000-000000000000",
        ),
        (
            Method::GET,
            "/sessions/018f0000-0000-7000-8000-000000000000",
        ),
        (
            Method::GET,
            "/sessions/018f0000-0000-7000-8000-000000000000/entries",
        ),
        (
            Method::POST,
            "/schedules/018f0000-0000-7000-8000-000000000000/run",
        ),
        (Method::GET, "/ws"),
        (Method::GET, "/me"),
        (Method::POST, "/auth/logout"),
    ] {
        let (st, v) = s.call(None, method.clone(), path, None).await;
        assert_eq!(st, StatusCode::UNAUTHORIZED, "{method} {path}: {v}");
        assert_eq!(v["code"], "unauthorized", "{method} {path}: {v}");
    }
    // A bad bearer token and an unknown dev header user name rule.
    let resp = s
        .http
        .get(format!("http://{}/api/v1/workspaces", s.addr))
        .header("authorization", "Bearer pry_nope")
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::UNAUTHORIZED);
    // The WebSocket upgrade without credentials fails.
    let req = format!("ws://{}/api/v1/ws", s.addr)
        .into_client_request()
        .unwrap();
    assert!(tokio_tungstenite::connect_async(req).await.is_err());
    // Dev header: /me works, once.
    let (st, v) = s.get("alice", "/me").await;
    assert_eq!(st, StatusCode::OK, "{v}");
    // JSON 404 and 405.
    let (st, v) = s.call(Some("alice"), Method::GET, "/nothing", None).await;
    assert_eq!(
        (st, v["code"].as_str()),
        (StatusCode::NOT_FOUND, Some("not_found"))
    );
    // An anonymous request to an unknown path gets 401: the auth layer comes first.
    let (st, v) = s.call(None, Method::GET, "/nothing", None).await;
    assert_eq!(
        (st, v["code"].as_str()),
        (StatusCode::UNAUTHORIZED, Some("unauthorized"))
    );
    let (st, v) = s
        .call(Some("alice"), Method::DELETE, "/workspaces", None)
        .await;
    assert_eq!(
        (st, v["code"].as_str()),
        (StatusCode::METHOD_NOT_ALLOWED, Some("method_not_allowed"))
    );
    // A handler 404 keeps its own body.
    let (st, v) = s
        .get("alice", "/workspaces/018f0000-0000-7000-8000-000000000000")
        .await;
    assert_eq!(st, StatusCode::NOT_FOUND);
    assert!(v["message"].as_str().unwrap().contains("workspace"));
    s.app.shutdown().await;
}

#[tokio::test]
async fn full_flow_with_a_runner() {
    let s = Server::new().await;
    assert_eq!(s.host.log(), ["startup"]);

    // Create the workspace. The hook starts the runner in the background.
    let ws = s.workspace("alice", "team").await;
    for _ in 0..100 {
        if s.host.log().contains(&format!("ensure {ws}")) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(s.host.log().contains(&format!("ensure {ws}")));

    // A project (git init in the runner) and a session.
    let project = s.project("alice", &ws, "app").await;
    let (_, p) = s.get("alice", &format!("/projects/{project}")).await;
    assert!(
        p["path"].as_str().unwrap().ends_with("/projects/app"),
        "{p}"
    );
    let mut watcher = s.ws("alice").await;
    watcher.subscribe(&[format!("workspace:{ws}")]).await;

    let session = s
        .session("alice", &project, json!({"mode": "checkout"}))
        .await;
    let sid = session["id"].as_str().unwrap().to_owned();
    let session_id: SessionId = sid.parse().unwrap();
    // The index has the pi session file from `start_session`.
    let row = s.app.state.db.get_session(&sid).await.unwrap().unwrap();
    assert!(row.pi_session_file.is_some());
    assert!(row.pi_session_id.is_some());

    // The workspace subscriber sees the session update.
    let msgs = watcher
        .until(|m| matches!(m, ServerMsg::SessionUpdated { session } if session.id == session_id))
        .await;
    assert!(!msgs.is_empty());

    // Subscribe to the session, send a prompt and read the events.
    let mut ws_client = s.ws("alice").await;
    ws_client.subscribe(&[format!("session:{sid}")]).await;
    let (st, v) = s
        .post(
            "alice",
            &format!("/sessions/{sid}/prompt"),
            json!({"text": "hello", "behavior": "prompt"}),
        )
        .await;
    assert_eq!(st, StatusCode::OK, "{v}");
    let msgs = ws_client
        .until(|m| event_type(m) == Some("agent_settled"))
        .await;
    let all = seqs(&msgs);
    assert!(all.len() >= 5, "{all:?}");
    for pair in all.windows(2) {
        assert_eq!(pair[1], pair[0] + 1, "events must be in order: {all:?}");
    }
    let last = *all.last().unwrap();

    // The index shows the state and the activity.
    let v = s.wait_status("alice", &sid, "idle").await;
    assert!(v["last_activity_at"].is_string(), "{v}");

    // Entries come from the pi `get_entries` command.
    let (st, v) = s.get("alice", &format!("/sessions/{sid}/entries")).await;
    assert_eq!(st, StatusCode::OK, "{v}");
    assert_eq!(v["cursor"], "c1");
    assert_eq!(v["entries"].as_array().unwrap().len(), 1);
    // The entries carry the epoch of the event stream and the position before the read.
    let epoch = v["epoch"]
        .as_str()
        .expect("epoch in the entries")
        .to_owned();
    assert!(v["last_seq"].as_u64().unwrap() >= last, "{v}");

    // A resync without an epoch cannot be trusted. The runner answers with a gap.
    ws_client
        .send(ClientMsg::Resync {
            epoch: None,
            session_id,
            last_seq: 2,
        })
        .await;
    let msgs = ws_client
        .until(|m| matches!(m, ServerMsg::ResyncResult { .. }))
        .await;
    assert!(seqs(&msgs).is_empty());
    assert!(matches!(
        msgs.last(),
        Some(ServerMsg::ResyncResult { status: ResyncStatus::Gap, epoch: Some(e), .. }) if *e == epoch
    ));

    // A resync with the epoch returns the missed events in the answer.
    ws_client
        .send(ClientMsg::Resync {
            epoch: Some(epoch.clone()),
            session_id,
            last_seq: 2,
        })
        .await;
    let msgs = ws_client
        .until(|m| matches!(m, ServerMsg::ResyncResult { .. }))
        .await;
    assert_eq!(seqs(&msgs), (3..=last).collect::<Vec<_>>());
    assert!(matches!(
        msgs.last(),
        Some(ServerMsg::ResyncResult { status: ResyncStatus::Replayed, last_seq, .. }) if *last_seq == last
    ));

    // A viewer who is not a member cannot see anything.
    let (st, _) = s.get("mallory", &format!("/sessions/{sid}")).await;
    assert_eq!(st, StatusCode::NOT_FOUND);

    // Archive the session. The row is stopped and archived.
    let (st, v) = s
        .patch(
            "alice",
            &format!("/sessions/{sid}"),
            json!({"archived": true}),
        )
        .await;
    assert_eq!(st, StatusCode::OK, "{v}");
    assert!(v["archived_at"].is_string());
    assert_eq!(v["status"], "stopped");
    // The runner forgot the session: its process and its event buffer are gone.
    let known = s
        .host
        .running
        .lock()
        .unwrap()
        .get(&ws)
        .unwrap()
        .daemon
        .supervisor()
        .session_ids();
    assert!(!known.contains(&sid), "{known:?}");

    // Archive the workspace: the hook stops the runner. Delete: the hook removes it.
    let (st, _) = s
        .patch(
            "alice",
            &format!("/workspaces/{ws}"),
            json!({"archived": true}),
        )
        .await;
    assert_eq!(st, StatusCode::OK);
    assert!(s.host.log().contains(&format!("stop {ws}")));
    let (st, _) = s
        .call(
            Some("alice"),
            Method::DELETE,
            &format!("/workspaces/{ws}"),
            None,
        )
        .await;
    assert_eq!(st, StatusCode::OK);
    assert!(s.host.log().contains(&format!("remove {ws}")));
    s.app.shutdown().await;
}

/// Wait until the number of activity guards is `want`.
async fn wait_guards(host: &FakeHost, want: usize) {
    for _ in 0..200 {
        if host.guards.load(std::sync::atomic::Ordering::SeqCst) == want {
            return;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    panic!(
        "expected {want} guards, have {}",
        host.guards.load(std::sync::atomic::Ordering::SeqCst)
    );
}

#[tokio::test]
async fn a_running_session_holds_the_runner_and_the_end_releases_it() {
    let s = Server::new().await;
    let ws = s.workspace("alice", "team").await;
    let mut sessions = Vec::new();
    for slug in ["one", "two"] {
        let project = s.project("alice", &ws, slug).await;
        let session = s
            .session("alice", &project, json!({"mode": "checkout"}))
            .await;
        sessions.push(session["id"].as_str().unwrap().to_owned());
    }
    // An idle session holds nothing.
    wait_guards(&s.host, 0).await;

    // The fake pi starts a run for the prompt `long`. The run sends no event after the start,
    // like a long tool call.
    for sid in &sessions {
        let (st, _) = s
            .post(
                "alice",
                &format!("/sessions/{sid}/prompt"),
                json!({"text": "long", "behavior": "prompt"}),
            )
            .await;
        assert_eq!(st, StatusCode::OK);
        s.wait_status("alice", sid, "running").await;
    }
    wait_guards(&s.host, 2).await;
    // The guards stay while the runs are quiet.
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert_eq!(s.host.guards.load(std::sync::atomic::Ordering::SeqCst), 2);

    // The end of one run releases its guard only.
    let (st, _) = s
        .post(
            "alice",
            &format!("/sessions/{}/abort", sessions[0]),
            json!({}),
        )
        .await;
    assert_eq!(st, StatusCode::OK);
    s.wait_status("alice", &sessions[0], "idle").await;
    wait_guards(&s.host, 1).await;

    // Closing the connection (the workspace is archived) releases the rest.
    let (st, _) = s
        .patch(
            "alice",
            &format!("/workspaces/{ws}"),
            json!({"archived": true}),
        )
        .await;
    assert_eq!(st, StatusCode::OK);
    wait_guards(&s.host, 0).await;
    s.app.shutdown().await;
}

#[tokio::test]
async fn the_guard_cap_comes_from_the_docker_config() {
    // A cap of one second: a quiet run loses its guard while its status stays `running`.
    let s = Server::with_options("[docker]\nsession_guard_max_quiet_secs = 1", None).await;
    let ws = s.workspace("alice", "team").await;
    let project = s.project("alice", &ws, "app").await;
    let session = s
        .session("alice", &project, json!({"mode": "checkout"}))
        .await;
    let sid = session["id"].as_str().unwrap().to_owned();
    let (st, _) = s
        .post(
            "alice",
            &format!("/sessions/{sid}/prompt"),
            json!({"text": "long", "behavior": "prompt"}),
        )
        .await;
    assert_eq!(st, StatusCode::OK);
    s.wait_status("alice", &sid, "running").await;
    wait_guards(&s.host, 1).await;
    wait_guards(&s.host, 0).await;
    let (_, v) = s.get("alice", &format!("/sessions/{sid}")).await;
    assert_eq!(v["status"], "running");
    s.app.shutdown().await;
}

/// Wait until the host log has `entry`.
async fn wait_log(host: &FakeHost, entry: &str) {
    for _ in 0..200 {
        if host.log().iter().any(|l| l == entry) {
            return;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    panic!("no `{entry}` in the host log: {:?}", host.log());
}

const IMAGE_CHECK: &str = "[docker]\nimage_check_interval_secs = 1";

#[tokio::test]
async fn an_idle_runner_with_an_old_image_is_created_again() {
    let s = Server::with_options(IMAGE_CHECK, None).await;
    let ws = s.workspace("alice", "team").await;
    let project = s.project("alice", &ws, "app").await;
    let session = s
        .session("alice", &project, json!({"mode": "checkout"}))
        .await;
    let sid = session["id"].as_str().unwrap().to_owned();
    // The host cannot tell: nothing happens, and the API has no flag.
    tokio::time::sleep(Duration::from_millis(1500)).await;
    assert!(!s.host.log().iter().any(|l| l.starts_with("recreate")));
    let (_, w) = s.get("alice", &format!("/workspaces/{ws}")).await;
    assert!(w.get("runner_image_outdated").is_none(), "{w}");

    *s.host.outdated.lock().unwrap() = Some(true);
    wait_log(&s.host, &format!("recreate {ws}")).await;
    // The old connection is gone and the idle session is stopped. The flag is gone too.
    s.wait_status("alice", &sid, "stopped").await;
    let (_, w) = s.get("alice", &format!("/workspaces/{ws}")).await;
    assert!(w.get("runner_image_outdated").is_none(), "{w}");
    s.app.shutdown().await;
}

#[tokio::test]
async fn an_idle_runner_without_a_connection_is_created_again() {
    // A new workspace starts its runner and does not connect. This is the state of each idle
    // runner after a server restart.
    let s = Server::with_options(IMAGE_CHECK, None).await;
    let ws = s.workspace("alice", "team").await;
    *s.host.outdated.lock().unwrap() = Some(true);
    wait_log(&s.host, &format!("recreate {ws}")).await;
    s.app.shutdown().await;
}

#[tokio::test]
async fn a_busy_runner_with_an_old_image_stays_and_shows_the_flag() {
    let s = Server::with_options(IMAGE_CHECK, None).await;
    let ws = s.workspace("alice", "team").await;
    let project = s.project("alice", &ws, "app").await;
    let session = s
        .session("alice", &project, json!({"mode": "checkout"}))
        .await;
    let sid = session["id"].as_str().unwrap().to_owned();
    let (st, _) = s
        .post(
            "alice",
            &format!("/sessions/{sid}/prompt"),
            json!({"text": "long", "behavior": "prompt"}),
        )
        .await;
    assert_eq!(st, StatusCode::OK);
    s.wait_status("alice", &sid, "running").await;
    *s.host.outdated.lock().unwrap() = Some(true);

    // The flag shows in the API after a check. The runner stays.
    let mut flagged = false;
    for _ in 0..100 {
        let (_, w) = s.get("alice", &format!("/workspaces/{ws}")).await;
        if w["runner_image_outdated"] == json!(true) {
            flagged = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(flagged, "the workspace has no outdated flag");
    let (_, list) = s.get("alice", "/workspaces").await;
    assert_eq!(list["items"][0]["runner_image_outdated"], json!(true));
    tokio::time::sleep(Duration::from_millis(1500)).await;
    assert!(!s.host.log().iter().any(|l| l.starts_with("recreate")));
    let (_, v) = s.get("alice", &format!("/sessions/{sid}")).await;
    assert_eq!(v["status"], "running");

    // The run ends. The next check creates the runner again.
    let (st, _) = s
        .post("alice", &format!("/sessions/{sid}/abort"), json!({}))
        .await;
    assert_eq!(st, StatusCode::OK);
    wait_log(&s.host, &format!("recreate {ws}")).await;
    s.app.shutdown().await;
}

#[tokio::test]
async fn a_runner_that_goes_away_releases_the_guards() {
    let s = Server::new().await;
    s.host
        .forward
        .store(true, std::sync::atomic::Ordering::SeqCst);
    let ws = s.workspace("alice", "team").await;
    let project = s.project("alice", &ws, "app").await;
    let session = s
        .session("alice", &project, json!({"mode": "checkout"}))
        .await;
    let sid = session["id"].as_str().unwrap().to_owned();
    let (st, _) = s
        .post(
            "alice",
            &format!("/sessions/{sid}/prompt"),
            json!({"text": "long", "behavior": "prompt"}),
        )
        .await;
    assert_eq!(st, StatusCode::OK);
    // The run must have started. A restart before it leaves nothing to stop: the session
    // stays `idle`. The guard exists before the run starts, so the guard is not enough.
    s.wait_status("alice", &sid, "running").await;
    wait_guards(&s.host, 1).await;
    // The runner restarts and forgets the session. The pool learns it and marks the session.
    s.host.restart_cut(&ws).await;
    // The pool marks the session `stopped` with the loss. The server then sends the continue
    // prompt at once, and the fake turn ends in a few milliseconds. So the test cannot rely
    // on a poll that sees `stopped`. It waits for the continue prompt and the end of its turn.
    wait_continue_prompts(&s, &sid, 1).await;
    s.wait_status("alice", &sid, "idle").await;
    // No guard of the lost run stays. The continue turn is over and released its own guard.
    wait_guards(&s.host, 0).await;
    s.app.shutdown().await;
}

#[tokio::test]
async fn a_reconnect_rebuilds_the_guards_of_running_sessions() {
    let s = Server::new().await;
    s.host
        .forward
        .store(true, std::sync::atomic::Ordering::SeqCst);
    let ws = s.workspace("alice", "team").await;
    let mut sessions = Vec::new();
    for slug in ["one", "two", "three"] {
        let project = s.project("alice", &ws, slug).await;
        let session = s
            .session("alice", &project, json!({"mode": "checkout"}))
            .await;
        sessions.push(session["id"].as_str().unwrap().to_owned());
    }
    // Two sessions run a quiet task. The third one is idle.
    for sid in &sessions[..2] {
        let (st, _) = s
            .post(
                "alice",
                &format!("/sessions/{sid}/prompt"),
                json!({"text": "long", "behavior": "prompt"}),
            )
            .await;
        assert_eq!(st, StatusCode::OK);
        s.wait_status("alice", sid, "running").await;
    }
    wait_guards(&s.host, 2).await;

    // The network breaks. The runner and its sessions stay. The pool drops the guards when it
    // loses the connection. It must hold the runner again from the states that the runner
    // reports after the reconnect.
    s.host.forwarders.lock().unwrap().get(&ws).unwrap().cut();
    // Four guards were taken in total: two before the cut, and two new ones after it.
    for _ in 0..200 {
        if s.host.acquired.load(std::sync::atomic::Ordering::SeqCst) >= 4 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    assert_eq!(s.host.acquired.load(std::sync::atomic::Ordering::SeqCst), 4);
    wait_guards(&s.host, 2).await;

    // A run that ends is released after the reconnect, and the idle session holds nothing.
    let (st, _) = s
        .post(
            "alice",
            &format!("/sessions/{}/abort", sessions[0]),
            json!({}),
        )
        .await;
    assert_eq!(st, StatusCode::OK);
    s.wait_status("alice", &sessions[0], "idle").await;
    wait_guards(&s.host, 1).await;
    s.app.shutdown().await;
}

#[tokio::test]
async fn a_runner_restart_stops_the_session_and_a_prompt_starts_it_again() {
    let s = Server::new().await;
    // A forwarder lets the test end the old connection. A stopped daemon keeps its connections.
    s.host
        .forward
        .store(true, std::sync::atomic::Ordering::SeqCst);
    let ws = s.workspace("alice", "team").await;
    let project = s.project("alice", &ws, "app").await;
    let session = s
        .session("alice", &project, json!({"mode": "checkout"}))
        .await;
    let sid = session["id"].as_str().unwrap().to_owned();
    let (st, _) = s
        .post(
            "alice",
            &format!("/sessions/{sid}/prompt"),
            json!({"text": "hello", "behavior": "prompt"}),
        )
        .await;
    assert_eq!(st, StatusCode::OK);
    s.wait_status("alice", &sid, "idle").await;
    let (_, before) = s.get("alice", &format!("/sessions/{sid}/entries")).await;
    let epoch_before = before["epoch"].as_str().expect("epoch").to_owned();
    assert!(before["last_seq"].as_u64().unwrap() > 1);

    // The runner restarts on the same address. It forgets all sessions.
    s.host.restart_cut(&ws).await;
    // The client reconnects and the pool marks the session as stopped.
    s.wait_status("alice", &sid, "stopped").await;

    // A new prompt starts the session again from the pi session file.
    let mut ws_client = s.ws("alice").await;
    ws_client.subscribe(&[format!("session:{sid}")]).await;
    let (st, v) = s
        .post(
            "alice",
            &format!("/sessions/{sid}/prompt"),
            json!({"text": "again", "behavior": "prompt"}),
        )
        .await;
    assert_eq!(st, StatusCode::OK, "{v}");
    let msgs = ws_client
        .until(|m| event_type(m) == Some("agent_settled"))
        .await;
    // The events of the restarted runner have a new epoch, and `seq` starts at 1 again.
    // The server does not drop them, although it saw a higher `seq` before the restart.
    let first = msgs
        .iter()
        .find_map(|m| match m {
            ServerMsg::SessionEvent { epoch, seq, .. } => Some((epoch.clone(), *seq)),
            _ => None,
        })
        .expect("a session event");
    assert_eq!(first.1, 1);
    let epoch_after = first.0.expect("epoch");
    assert_ne!(epoch_after, epoch_before);
    let v = s.wait_status("alice", &sid, "idle").await;
    assert_eq!(v["status"], "idle");
    // The entries show the new epoch too.
    let (_, after) = s.get("alice", &format!("/sessions/{sid}/entries")).await;
    assert_eq!(after["epoch"], epoch_after.as_str());
    s.app.shutdown().await;
}

#[tokio::test]
async fn an_unavailable_host_gives_a_runner_error_and_no_session() {
    struct Down;
    #[async_trait]
    impl WorkspaceHost for Down {
        async fn ensure_running(&self, _: &str) -> Result<RunnerEndpoint, HostError> {
            Err(HostError("docker is down".to_owned()))
        }
        async fn stop(&self, _: &str) -> Result<(), HostError> {
            Ok(())
        }
        async fn remove(&self, _: &str) -> Result<(), HostError> {
            Ok(())
        }
        async fn startup(&self) -> Result<Vec<String>, HostError> {
            Err(HostError("docker is down".to_owned()))
        }
    }
    let dir = TempDir::new().unwrap();
    let ws_root = dir.path().join("ws");
    let db = Db::open_memory(SecretsKey::from_slice(&[7u8; 32]).unwrap())
        .await
        .unwrap();
    db.migrate().await.unwrap();
    let config = config(&dir, &ws_root);
    // The app starts although the startup reconcile fails.
    let app = app::build(
        &config,
        db,
        AppDeps {
            host: Arc::new(Down),
            client_tweak: None,
            on_runner_connected: None,
            proxy_resolver: None,
        },
    )
    .await
    .unwrap();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let router = app.router.clone();
    tokio::spawn(async move {
        let _ = axum::serve(listener, router).await;
    });
    let http = reqwest::Client::new();
    let base = format!("http://{addr}/api/v1");
    let created: Value = http
        .post(format!("{base}/workspaces"))
        .header("x-perry-dev-user", "alice")
        .json(&json!({"slug": "team", "name": "team"}))
        .send()
        .await
        .unwrap()
        .json()
        .await
        .unwrap();
    let ws = created["id"].as_str().unwrap();
    let resp = http
        .post(format!("{base}/workspaces/{ws}/projects"))
        .header("x-perry-dev-user", "alice")
        .json(&json!({"slug": "app", "name": "app"}))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::SERVICE_UNAVAILABLE);
    let body: Value = resp.json().await.unwrap();
    assert_eq!(body["code"], "runner_unavailable");
    app.shutdown().await;
}

#[tokio::test]
async fn the_start_fixes_the_index_and_tracks_running_sessions() {
    // First run: make a workspace with two live sessions.
    let first = Server::new().await;
    let ws = first.workspace("alice", "team").await;
    let project = first.project("alice", &ws, "app").await;
    let a = first
        .session("alice", &project, json!({"mode": "checkout"}))
        .await;
    let a = a["id"].as_str().unwrap().to_owned();
    first.wait_status("alice", &a, "idle").await;
    let db = first.app.state.db.clone();
    // The status column of a session of a workspace without a runner stays `idle`.
    first.app.shutdown().await;
    first.host.halt(&ws).await;

    // Second run, same database, and the host does not report the workspace as running.
    let dir = TempDir::new().unwrap();
    let second = Server::with_db(Some((db, dir)), |_| {}).await;
    // The restore task runs in the background.
    second.wait_status("alice", &a, "stopped").await;
    second.app.shutdown().await;
}

#[tokio::test]
async fn a_running_runner_that_forgot_a_session_marks_it_stopped_at_start() {
    let first = Server::new().await;
    let ws = first.workspace("alice", "team").await;
    let project = first.project("alice", &ws, "app").await;
    let a = first
        .session("alice", &project, json!({"mode": "checkout"}))
        .await;
    let a = a["id"].as_str().unwrap().to_owned();
    first.wait_status("alice", &a, "idle").await;
    let db = first.app.state.db.clone();
    first.app.shutdown().await;
    first.host.halt(&ws).await;

    // The second run reports the workspace as running. Its runner is new and has no session.
    // The session is quiet, so only the check at start can find the problem.
    let dir = TempDir::new().unwrap();
    let ws2 = ws.clone();
    let second = Server::with_db(Some((db, dir)), move |host| {
        *host.initial.lock().unwrap() = vec![ws2];
    })
    .await;
    second.wait_status("alice", &a, "stopped").await;
    second.app.shutdown().await;
}

#[tokio::test]
async fn a_reconcile_failure_does_not_touch_the_index() {
    let first = Server::new().await;
    let ws = first.workspace("alice", "team").await;
    let project = first.project("alice", &ws, "app").await;
    let a = first
        .session("alice", &project, json!({"mode": "checkout"}))
        .await;
    let a = a["id"].as_str().unwrap().to_owned();
    first.wait_status("alice", &a, "idle").await;
    let db = first.app.state.db.clone();
    first.app.shutdown().await;
    first.host.halt(&ws).await;

    struct Unknown;
    #[async_trait]
    impl WorkspaceHost for Unknown {
        async fn ensure_running(&self, _: &str) -> Result<RunnerEndpoint, HostError> {
            Err(HostError("docker is down".to_owned()))
        }
        async fn stop(&self, _: &str) -> Result<(), HostError> {
            Ok(())
        }
        async fn remove(&self, _: &str) -> Result<(), HostError> {
            Ok(())
        }
        async fn startup(&self) -> Result<Vec<String>, HostError> {
            Err(HostError("docker is down".to_owned()))
        }
    }
    let dir = TempDir::new().unwrap();
    let config = config(&dir, &dir.path().join("ws"));
    let app = app::build(
        &config,
        db.clone(),
        AppDeps {
            host: Arc::new(Unknown),
            client_tweak: None,
            on_runner_connected: None,
            proxy_resolver: None,
        },
    )
    .await
    .unwrap();
    tokio::time::sleep(Duration::from_millis(300)).await;
    let row = db.get_session(&a).await.unwrap().unwrap();
    assert_eq!(row.status, perry_server::db::SessionStatus::Idle);
    app.shutdown().await;
}

#[tokio::test]
async fn shutdown_finishes_with_an_open_websocket() {
    let s = Server::new().await;
    let mut client = s.ws("alice").await;
    client.send(ClientMsg::Ping).await;
    assert!(matches!(client.next().await, ServerMsg::Pong));
    tokio::time::timeout(Duration::from_secs(5), s.app.shutdown())
        .await
        .expect("shutdown did not finish");
}

struct CountHook(Arc<Mutex<Vec<String>>>);

#[async_trait]
impl RunnerConnectHook for CountHook {
    async fn connected(
        &self,
        workspace: perry_protocol::WorkspaceId,
        _runner: Arc<dyn perry_server::api::RunnerClient>,
    ) {
        self.0.lock().unwrap().push(workspace.to_string());
    }
}

#[tokio::test]
async fn the_connect_hook_runs_once_at_the_first_connect() {
    let calls = Arc::new(Mutex::new(Vec::new()));
    let dir = TempDir::new().unwrap();
    let ws_root = dir.path().join("ws");
    std::fs::create_dir_all(&ws_root).unwrap();
    let db = Db::open_memory(SecretsKey::from_slice(&[7u8; 32]).unwrap())
        .await
        .unwrap();
    db.migrate().await.unwrap();
    let host = FakeHost::new(ws_root.clone());
    let app = app::build(
        &config(&dir, &ws_root),
        db,
        AppDeps {
            host: host.clone(),
            client_tweak: Some(Arc::new(|c| {
                c.backoff_min = Duration::from_millis(50);
                c.backoff_max = Duration::from_millis(200);
            })),
            on_runner_connected: Some(Arc::new(CountHook(calls.clone()))),
            proxy_resolver: None,
        },
    )
    .await
    .unwrap();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let router = app.router.clone();
    tokio::spawn(async move {
        let _ = axum::serve(listener, router).await;
    });
    let s = Server {
        app,
        host: host.clone(),
        addr,
        http: reqwest::Client::new(),
        _dir: dir,
    };
    let ws = s.workspace("alice", "team").await;
    s.project("alice", &ws, "app").await;
    assert_eq!(calls.lock().unwrap().len(), 1);
    // More requests on the same connection do not run the hook again.
    s.project("alice", &ws, "other").await;
    assert_eq!(calls.lock().unwrap().len(), 1);
    s.app.shutdown().await;
}

// ----- WI-023: config push, scheduler and proxy in the full app -----

/// A proxy resolver that sends every port to one fake upstream on 127.0.0.1.
struct FixedUpstream(String);

impl UpstreamResolver for FixedUpstream {
    fn authority(&self, _workspace_id: &str, _port: u16) -> String {
        self.0.clone()
    }
}

/// The fake upstream: it answers with the path and the `x-perry-*` header names it got.
async fn start_upstream() -> SocketAddr {
    let app = axum::Router::new().fallback(|req: axum::extract::Request| async move {
        format!("upstream saw {}", req.uri().path())
    });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    addr
}

async fn wait_for<F: std::future::Future<Output = bool>>(what: &str, mut check: impl FnMut() -> F) {
    for _ in 0..200 {
        if check().await {
            return;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("timeout while waiting for: {what}");
}

#[tokio::test]
async fn config_push_schedule_and_proxy_work_in_the_full_app() {
    let upstream = start_upstream().await;
    let s = Server::with_options(
        r#"
[proxy]
base_domain = "ws.perry.test"

[scheduler]
tick_interval_secs = 1
"#,
        Some(Arc::new(FixedUpstream(upstream.to_string()))),
    )
    .await;
    let ws = s.workspace("alice", "team").await;
    let agents = s._dir.path().join("ws/AGENTS.md");

    // 1. Config push. The write comes before the runner connects: it is `pending`. The
    //    connect push delivers it before the first request that starts work goes on.
    let put = |content: &str| {
        s.http
            .put(format!(
                "http://{}/api/v1/workspaces/{ws}/config/files/AGENTS.md",
                s.addr
            ))
            .header("x-perry-dev-user", "alice")
            .json(&json!({ "content": content }))
            .send()
    };
    let r = put("first").await.unwrap();
    assert_eq!(r.status(), StatusCode::OK);
    assert_eq!(r.headers()["x-perry-sync"], "pending");
    assert!(!agents.exists());
    let project = s.project("alice", &ws, "app").await;
    assert_eq!(std::fs::read_to_string(&agents).unwrap(), "first");
    // The runner is connected now: a new write goes through `sync_config` at once.
    let r = put("second").await.unwrap();
    assert_eq!(r.headers()["x-perry-sync"], "ok");
    assert_eq!(std::fs::read_to_string(&agents).unwrap(), "second");

    // 2. Scheduler. A due schedule starts a session with the trigger `schedule`.
    let (st, v) = s
        .post(
            "alice",
            &format!("/workspaces/{ws}/schedules"),
            json!({"name": "n", "project_id": project, "cron": "0 0 1 1 *", "timezone": "UTC",
                   "prompt": "hello", "worktree_mode": "checkout", "overlap": "skip",
                   "catch_up": "skip"}),
        )
        .await;
    assert_eq!(st, StatusCode::CREATED, "{v}");
    let schedule = v["id"].as_str().unwrap().to_owned();
    let due = chrono::Utc::now() - chrono::Duration::seconds(1);
    s.app
        .state
        .db
        .update_schedule(
            &schedule,
            perry_server::db::UpdateSchedule {
                next_run_at: Some(Some(perry_server::db::format_time(due))),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    wait_for("a scheduled session", || async {
        let (_, v) = s
            .get(
                "alice",
                &format!("/workspaces/{ws}/sessions?trigger=schedule"),
            )
            .await;
        !v["items"].as_array().unwrap().is_empty()
    })
    .await;
    wait_for("a finished run", || async {
        let (_, v) = s.get("alice", &format!("/schedules/{schedule}/runs")).await;
        v["items"][0]["outcome"].is_string()
    })
    .await;

    // 3. Proxy. The runner must look `running` to the proxy (the fake host keeps `none`).
    s.app
        .state
        .db
        .update_workspace(
            &ws,
            perry_server::db::UpdateWorkspace {
                runner_state: Some("running".to_owned()),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    let nocookie = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .unwrap();
    let host = "3000--team.ws.perry.test";
    let at = |host: &str, path: &str| {
        nocookie
            .get(format!("http://{}{path}", s.addr))
            .header("host", host)
    };
    // A proxy host never reaches the auth layer: the answer is a redirect, not a 401.
    let r = at(host, "/page").send().await.unwrap();
    assert_eq!(r.status(), StatusCode::FOUND);
    let location = url::Url::parse(r.headers()["location"].to_str().unwrap()).unwrap();
    assert_eq!(location.path(), "/api/v1/proxy/authorize");
    let bind_cookie = r.headers()["set-cookie"]
        .to_str()
        .unwrap()
        .split(';')
        .next()
        .unwrap()
        .to_owned();
    // The grant route is behind the auth layer.
    let authorize = format!("{}?{}", location.path(), location.query().unwrap());
    let r = at("127.0.0.1", &authorize).send().await.unwrap();
    assert_eq!(r.status(), StatusCode::UNAUTHORIZED);
    let r = at("127.0.0.1", &authorize)
        .header("x-perry-dev-user", "alice")
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::FOUND, "{:?}", r.text().await);
    let exchange = url::Url::parse(r.headers()["location"].to_str().unwrap()).unwrap();
    let r = at(
        host,
        &format!("{}?{}", exchange.path(), exchange.query().unwrap()),
    )
    .header("cookie", &bind_cookie)
    .send()
    .await
    .unwrap();
    assert_eq!(r.status(), StatusCode::FOUND);
    let proxy_cookie = r.headers()["set-cookie"]
        .to_str()
        .unwrap()
        .split(';')
        .next()
        .unwrap()
        .to_owned();
    let r = at(host, "/page")
        .header("cookie", &proxy_cookie)
        .send()
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::OK);
    assert_eq!(r.text().await.unwrap(), "upstream saw /page");
    // Other hosts still reach the API.
    let (st, _) = s.get("alice", "/me").await;
    assert_eq!(st, StatusCode::OK);

    s.app.shutdown().await;
}

#[tokio::test]
async fn each_reconnect_pushes_the_config_before_requests_go_on() {
    let s = Server::new().await;
    s.host
        .forward
        .store(true, std::sync::atomic::Ordering::SeqCst);
    let ws = s.workspace("alice", "team").await;
    let (st, _) = s
        .call(
            Some("alice"),
            Method::PUT,
            &format!("/workspaces/{ws}/config/files/AGENTS.md"),
            Some(json!({"content": "kept"})),
        )
        .await;
    assert_eq!(st, StatusCode::OK);
    s.project("alice", &ws, "app").await;
    let agents = s._dir.path().join("ws/AGENTS.md");
    assert_eq!(std::fs::read_to_string(&agents).unwrap(), "kept");

    // The connection breaks. While it is down, the config changes in the database only.
    let forwarder = s.host.forwarders.lock().unwrap().get(&ws).unwrap().clone();
    forwarder.cut();
    let (_, me) = s.get("alice", "/me").await;
    s.app
        .state
        .db
        .put_config_file(
            perry_server::db::ConfigScope::Workspace,
            Some(&ws),
            "AGENTS.md",
            "changed",
            me["user"]["id"].as_str().unwrap(),
        )
        .await
        .unwrap();
    // The client connects again. The first request that works must come after the push of the
    // new connection. A request on the old, dead connection fails, and the test tries again.
    let mut done = false;
    for _ in 0..50 {
        let (st, _) = s
            .post(
                "alice",
                &format!("/workspaces/{ws}/projects"),
                json!({"slug": "other", "name": "other"}),
            )
            .await;
        if st == StatusCode::CREATED {
            done = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert!(done, "the request never worked after the reconnect");
    assert_eq!(std::fs::read_to_string(&agents).unwrap(), "changed");
    s.app.shutdown().await;
}

#[tokio::test]
async fn an_idle_stop_of_the_runner_marks_the_sessions_stopped() {
    let s = Server::new().await;
    let ws = s.workspace("alice", "team").await;
    let project = s.project("alice", &ws, "app").await;
    let session = s
        .session("alice", &project, json!({"mode": "checkout"}))
        .await;
    let sid = session["id"].as_str().unwrap().to_owned();
    s.wait_status("alice", &sid, "idle").await;

    // The host stops the runner by itself and tells the app.
    s.host.halt(&ws).await;
    let listener = s.host.listener.lock().unwrap().clone().unwrap();
    listener(ws.clone());
    s.wait_status("alice", &sid, "stopped").await;

    // A prompt starts the runner and the session again.
    let (st, v) = s
        .post(
            "alice",
            &format!("/sessions/{sid}/prompt"),
            json!({"text": "again", "behavior": "prompt"}),
        )
        .await;
    assert!(st.is_success(), "{v}");
    s.app.shutdown().await;
}

#[tokio::test]
async fn a_turned_off_scheduler_starts_nothing() {
    let s = Server::with_options(
        r#"
[scheduler]
enabled = false
tick_interval_secs = 1
"#,
        None,
    )
    .await;
    let ws = s.workspace("alice", "team").await;
    let project = s.project("alice", &ws, "app").await;
    let (st, v) = s
        .post(
            "alice",
            &format!("/workspaces/{ws}/schedules"),
            json!({"name": "n", "project_id": project, "cron": "0 0 1 1 *", "timezone": "UTC",
                   "prompt": "hello", "worktree_mode": "checkout", "overlap": "skip", "catch_up": "skip"}),
        )
        .await;
    assert_eq!(st, StatusCode::CREATED, "{v}");
    let due = chrono::Utc::now() - chrono::Duration::seconds(1);
    s.app
        .state
        .db
        .update_schedule(
            v["id"].as_str().unwrap(),
            perry_server::db::UpdateSchedule {
                next_run_at: Some(Some(perry_server::db::format_time(due))),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    tokio::time::sleep(Duration::from_secs(3)).await;
    let (_, v) = s
        .get(
            "alice",
            &format!("/workspaces/{ws}/sessions?trigger=schedule"),
        )
        .await;
    assert!(v["items"].as_array().unwrap().is_empty());
    s.app.shutdown().await;
}

#[tokio::test]
async fn the_app_serves_the_web_files_and_keeps_the_api() {
    let web = TempDir::new().unwrap();
    std::fs::write(web.path().join("index.html"), "<html>perry app</html>").unwrap();
    std::fs::write(web.path().join("perry_bg.wasm"), b"\0asm\x01\0\0\0").unwrap();
    let extra = format!("[web]\ndir = \"{}\"\n", web.path().display());
    let s = Server::with_options(&extra, None).await;
    let url = |p: &str| format!("http://{}{p}", s.addr);
    // The index needs the session (dev header here). The wasm file is public.
    let res = s
        .http
        .get(url("/"))
        .header("accept", "text/html")
        .header("x-perry-dev-user", "alice")
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    assert_eq!(res.headers()["cache-control"], "no-cache");
    assert_eq!(res.text().await.unwrap(), "<html>perry app</html>");
    let res = s.http.get(url("/perry_bg.wasm")).send().await.unwrap();
    assert_eq!(res.status(), StatusCode::OK);
    assert_eq!(res.headers()["content-type"], "application/wasm");
    // An unknown API path is a JSON 404.
    let res = s
        .http
        .get(url("/api/v1/nope"))
        .header("accept", "text/html")
        .header("x-perry-dev-user", "alice")
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::NOT_FOUND);
    assert_eq!(res.json::<Value>().await.unwrap()["code"], "not_found");
}

#[tokio::test]
async fn the_app_does_not_start_with_a_bad_web_dir() {
    for make in [false, true] {
        let dir = TempDir::new().unwrap();
        let web = dir.path().join("web");
        if make {
            std::fs::create_dir(&web).unwrap();
        }
        let db = Db::open_memory(SecretsKey::from_slice(&[7u8; 32]).unwrap())
            .await
            .unwrap();
        db.migrate().await.unwrap();
        let ws_root = dir.path().join("ws");
        std::fs::create_dir_all(&ws_root).unwrap();
        let deps = AppDeps {
            host: FakeHost::new(ws_root.clone()),
            client_tweak: None,
            on_runner_connected: None,
            proxy_resolver: None,
        };
        let extra = format!("[web]\ndir = \"{}\"\n", web.display());
        let err = match app::build(&config_with(&dir, &ws_root, &extra), db, deps).await {
            Ok(_) => panic!("the app started"),
            Err(e) => e.to_string(),
        };
        assert!(err.contains("web.dir"), "{err}");
        assert!(err.contains(web.to_str().unwrap()), "{err}");
    }
}

/// One HTTP call to the loopback API of a runner, as the pi extension makes it.
async fn extension_call(
    base: &str,
    method: Method,
    path: &str,
    token: &str,
    body: Option<Value>,
) -> (StatusCode, Value) {
    let mut req = reqwest::Client::new()
        .request(method, format!("{base}{path}"))
        .bearer_auth(token);
    if let Some(body) = body {
        req = req.json(&body);
    }
    let res = req.send().await.unwrap();
    let status = res.status();
    (status, res.json::<Value>().await.unwrap_or(Value::Null))
}

/// The whole delegate path with a real pool and runner daemon: the extension (played by the
/// test) asks the runner, the runner sends `create_delegate` on the server connection, the
/// server handles it in its own task (it calls `start_session` and `prompt` on the same
/// connection) and answers, and the result comes back through the long poll.
#[tokio::test]
async fn a_delegate_runs_through_the_runner_request_path() {
    let s = Server::new().await;
    let ws = s.workspace("alice", "team").await;
    let project = s.project("alice", &ws, "app").await;
    let parent = s
        .session("alice", &project, json!({"mode": "checkout"}))
        .await;
    let parent_id = parent["id"].as_str().unwrap().to_owned();
    let (url, token) = {
        let running = s.host.running.lock().unwrap();
        let delegates = running.get(&ws).unwrap().daemon.delegates().clone();
        (
            delegates.url().unwrap().to_owned(),
            delegates.issue_token(parent_id.parse().unwrap(), 0),
        )
    };
    let body = json!({"parent_session_id": parent_id, "tool_call_id": "call-1",
                      "task": "write the part", "title": "Part", "model": "fake-model"});
    let (status, made) =
        extension_call(&url, Method::POST, "/delegates", &token, Some(body.clone())).await;
    assert_eq!(status, StatusCode::OK, "{made}");
    let delegate_id = made["session_id"].as_str().unwrap().to_owned();

    // The same key gives the same session.
    let (status, again) =
        extension_call(&url, Method::POST, "/delegates", &token, Some(body)).await;
    assert_eq!(status, StatusCode::OK, "{again}");
    assert_eq!(again["session_id"], made["session_id"]);

    // The long poll answers when the first run ends.
    let mut result = Value::Null;
    for _ in 0..40 {
        let (status, v) = extension_call(
            &url,
            Method::GET,
            &format!("/delegates/{delegate_id}/result"),
            &token,
            None,
        )
        .await;
        assert_eq!(status, StatusCode::OK, "{v}");
        if v["status"] != "running" {
            result = v;
            break;
        }
    }
    assert_eq!(result["status"], "done", "{result}");
    assert_eq!(result["text"], "answer to write the part");

    // The delegate is a normal session with a parent. The top-level list leaves it out.
    let (_, one) = s.get("alice", &format!("/sessions/{delegate_id}")).await;
    assert_eq!(one["parent_session_id"], json!(parent_id));
    assert_eq!(one["trigger"], "delegate");
    assert_eq!(one["title"], "Part");
    assert!(one["worktree"].is_null());
    let (_, list) = s
        .get("alice", &format!("/sessions/{parent_id}/delegates"))
        .await;
    assert_eq!(list["items"].as_array().unwrap().len(), 1);
    let (_, top) = s.get("alice", &format!("/workspaces/{ws}/sessions")).await;
    assert_eq!(top["items"].as_array().unwrap().len(), 1);

    // A parent that the server does not know gets an error from the server.
    let missing = uuid::Uuid::now_v7().to_string();
    let other_token = {
        let running = s.host.running.lock().unwrap();
        running
            .get(&ws)
            .unwrap()
            .daemon
            .delegates()
            .issue_token(missing.parse().unwrap(), 0)
    };
    let (status, v) = extension_call(
        &url,
        Method::POST,
        "/delegates",
        &other_token,
        Some(json!({"parent_session_id": missing, "tool_call_id": "x", "task": "t"})),
    )
    .await;
    assert_eq!(status, StatusCode::NOT_FOUND, "{v}");
}

#[tokio::test]
async fn the_version_says_if_the_server_serves_a_web_client() {
    let web = TempDir::new().unwrap();
    std::fs::write(web.path().join("index.html"), "<html></html>").unwrap();
    for (extra, served) in [
        (String::new(), false),
        (format!("[web]\ndir = \"{}\"\n", web.path().display()), true),
        // Headless: `enabled = false` turns the client off, and the directory is not checked.
        (
            format!(
                "[web]\ndir = \"{}\"\nenabled = false\n",
                web.path().display()
            ),
            false,
        ),
        (
            "[web]\ndir = \"/no/such/dir\"\nenabled = false\n".to_owned(),
            false,
        ),
    ] {
        let s = Server::with_options(&extra, None).await;
        let res = s
            .http
            .get(format!("http://{}/api/v1/version", s.addr))
            .header("origin", "https://any.example")
            .send()
            .await
            .unwrap();
        assert_eq!(res.status(), StatusCode::OK);
        // The version answers any origin.
        assert_eq!(
            res.headers()["access-control-allow-origin"],
            "https://any.example"
        );
        let v = res.json::<Value>().await.unwrap();
        assert_eq!(v["web_client"], served, "{extra}");
        assert_eq!(v["version"], env!("CARGO_PKG_VERSION"));
        // The build id starts with the version and has a `+`.
        let build = v["build"].as_str().expect("the version has a build id");
        assert!(
            build.starts_with(&format!("{}+", env!("CARGO_PKG_VERSION"))),
            "{build}"
        );
        assert_eq!(build, perry_server::BUILD_ID);
        if !served {
            // No web client: the root is the "not installed" page, not the app.
            let res = s
                .http
                .get(format!("http://{}/", s.addr))
                .header("accept", "text/html")
                .header("x-perry-dev-user", "alice")
                .send()
                .await
                .unwrap();
            assert_eq!(res.status(), StatusCode::NOT_FOUND);
        }
    }
}

#[tokio::test]
async fn the_api_answers_the_default_hosted_origin_only() {
    let s = Server::new().await;
    let url = format!("http://{}/api/v1/workspaces", s.addr);
    // The preflight needs no credential. The default list has the official hosted client.
    let res = s
        .http
        .request(Method::OPTIONS, &url)
        .header("origin", "https://ssttevee.github.io")
        .header("access-control-request-method", "GET")
        .header("access-control-request-headers", "authorization")
        .send()
        .await
        .unwrap();
    assert_eq!(res.status(), StatusCode::NO_CONTENT);
    assert_eq!(
        res.headers()["access-control-allow-origin"],
        "https://ssttevee.github.io"
    );
    // Another origin gets no CORS headers.
    let res = s
        .http
        .get(&url)
        .header("origin", "https://evil.example")
        .header("x-perry-dev-user", "alice")
        .send()
        .await
        .unwrap();
    assert!(res.headers().get("access-control-allow-origin").is_none());
}

#[tokio::test]
async fn a_browser_websocket_signs_in_with_the_bearer_subprotocol() {
    use perry_server::db::{NewApiToken, TokenKind};
    use sha2::{Digest, Sha256};
    let s = Server::new().await;
    let db = &s.app.state.db;
    let user = db
        .upsert_user_from_oidc(perry_server::db::OidcLogin {
            issuer: "test".into(),
            sub: "ws-user".into(),
            email: None,
            display_name: None,
            is_admin: false,
        })
        .await
        .unwrap();
    let raw = "pry_wstokenwstokenwstokenwstokenwstokenwstoken1";
    db.create_api_token(NewApiToken {
        user_id: user.id,
        kind: TokenKind::Desktop,
        token_hash: Sha256::digest(raw.as_bytes()).to_vec(),
        name: None,
        expires_at: None,
    })
    .await
    .unwrap();
    let connect = |origin: Option<&str>, protocols: String| {
        let mut req = format!("ws://{}/api/v1/ws", s.addr)
            .into_client_request()
            .unwrap();
        if let Some(o) = origin {
            req.headers_mut().insert("origin", o.parse().unwrap());
        }
        req.headers_mut()
            .insert("sec-websocket-protocol", protocols.parse().unwrap());
        tokio_tungstenite::connect_async(req)
    };
    // A trusted origin: the server selects `perry.v1` only.
    let (mut stream, res) = connect(
        Some("https://ssttevee.github.io"),
        format!("perry.v1, perry.bearer.{raw}"),
    )
    .await
    .unwrap();
    assert_eq!(res.headers()["sec-websocket-protocol"], "perry.v1");
    stream
        .send(Message::Text(
            serde_json::to_string(&ClientMsg::Ping).unwrap().into(),
        ))
        .await
        .unwrap();
    let reply = stream.next().await.unwrap().unwrap();
    assert!(reply.to_text().unwrap().contains("pong"), "{reply:?}");
    // An untrusted origin, a wrong token, and a missing `perry.v1` fail.
    assert!(
        connect(
            Some("https://evil.example"),
            format!("perry.v1, perry.bearer.{raw}")
        )
        .await
        .is_err()
    );
    assert!(
        connect(
            Some("https://ssttevee.github.io"),
            "perry.v1, perry.bearer.pry_bad".into()
        )
        .await
        .is_err()
    );
    assert!(
        connect(
            Some("https://ssttevee.github.io"),
            format!("perry.bearer.{raw}")
        )
        .await
        .is_err()
    );
    // A native client has no `Origin` and uses a header. The dev header still works.
    let ws = s.ws("alice").await;
    drop(ws);
}

// ---- continue after a restart (WI-112) ----

/// The prompts of a session that the system user sent (the continue prompts).
async fn continue_prompts(s: &Server, sid: &str) -> Vec<String> {
    let (_, v) = s.get("alice", &format!("/sessions/{sid}/prompts")).await;
    v["items"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|p| p["display_name"] == "Perry")
        .map(|p| p["text"].as_str().unwrap().to_owned())
        .collect()
}

async fn wait_continue_prompts(s: &Server, sid: &str, count: usize) -> Vec<String> {
    for _ in 0..200 {
        let found = continue_prompts(s, sid).await;
        if found.len() >= count {
            return found;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("no continue prompt: {:?}", continue_prompts(s, sid).await);
}

/// Start a session that works (a long prompt) behind a forwarder.
async fn working_session(s: &Server, prompt: &str) -> (String, String) {
    s.host
        .forward
        .store(true, std::sync::atomic::Ordering::SeqCst);
    let ws = s.workspace("alice", "team").await;
    let project = s.project("alice", &ws, "app").await;
    let session = s
        .session("alice", &project, json!({"mode": "checkout"}))
        .await;
    let sid = session["id"].as_str().unwrap().to_owned();
    let (st, _) = s
        .post(
            "alice",
            &format!("/sessions/{sid}/prompt"),
            json!({"text": prompt, "behavior": "prompt"}),
        )
        .await;
    assert_eq!(st, StatusCode::OK);
    (ws, sid)
}

/// Restart the runner: a new daemon with no sessions, and the old connection ends.
async fn restart_runner(s: &Server, ws: &str) {
    s.host.restart_cut(ws).await;
}

#[tokio::test]
async fn a_restart_during_a_turn_sends_exactly_one_continue_prompt() {
    let s = Server::new().await;
    let (ws, sid) = working_session(&s, "long").await;
    s.wait_status("alice", &sid, "running").await;
    restart_runner(&s, &ws).await;
    let sent = wait_continue_prompts(&s, &sid, 1).await;
    assert!(
        sent[0].starts_with(
            "[Perry] Your last turn stopped because the workspace container restarted"
        )
    );
    assert!(!sent[0].contains("got no answer"));
    // The continue prompt runs and ends. The record of the loss is gone.
    let v = s.wait_status("alice", &sid, "idle").await;
    assert!(v.get("interruption").is_none(), "{v}");
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert_eq!(continue_prompts(&s, &sid).await.len(), 1);
    s.app.shutdown().await;
}

/// The server itself creates the workspace container again (WI-118). The turn stops with the
/// cause "created again", and not with the exit of the agent process.
#[tokio::test]
async fn a_recreate_gives_the_continue_prompt_a_restart_cause() {
    let s = Server::new().await;
    let (ws, sid) = working_session(&s, "long").await;
    s.wait_status("alice", &sid, "running").await;
    // The admin route calls this hook.
    let row = s.app.state.db.get_workspace(&ws).await.unwrap().unwrap();
    s.app.state.hooks.recreate(&row).await.unwrap();
    let sent = wait_continue_prompts(&s, &sid, 1).await;
    assert!(
        sent[0].contains("the workspace container restarted (it was created again)"),
        "{}",
        sent[0]
    );
    assert!(!sent[0].contains("process exited"), "{}", sent[0]);
    s.app.shutdown().await;
}

/// A dead workspace container while the server runs (WI-118): the pool starts it again with
/// a back-off, and the turn continues once.
#[tokio::test]
async fn a_killed_container_is_started_again_and_the_turn_continues() {
    let s = Server::new().await;
    let (ws, sid) = working_session(&s, "long").await;
    s.wait_status("alice", &sid, "running").await;
    // The first two starts fail (for example an image pull error). The third works.
    s.host
        .recover_failures
        .store(2, std::sync::atomic::Ordering::SeqCst);
    s.host.kill(&ws).await;
    let sent = wait_continue_prompts(&s, &sid, 1).await;
    assert!(
        sent[0].starts_with("[Perry] Your last turn stopped"),
        "{}",
        sent[0]
    );
    let recovers = s
        .host
        .log()
        .iter()
        .filter(|l| l.starts_with("recover"))
        .count();
    assert!(recovers >= 3, "{recovers}");
    s.wait_status("alice", &sid, "idle").await;
    tokio::time::sleep(Duration::from_millis(400)).await;
    assert_eq!(continue_prompts(&s, &sid).await.len(), 1);
    s.app.shutdown().await;
}

/// An admin stop or an archive evicts the connection. The pool does not start the container.
#[tokio::test]
async fn an_evicted_connection_is_not_started_again() {
    let s = Server::new().await;
    let (ws, _sid) = working_session(&s, "long").await;
    let row = s.app.state.db.get_workspace(&ws).await.unwrap().unwrap();
    s.app.state.hooks.archived(&row).await.unwrap();
    tokio::time::sleep(Duration::from_millis(500)).await;
    assert!(
        !s.host.log().iter().any(|l| l.starts_with("recover")),
        "{:?}",
        s.host.log()
    );
    s.app.shutdown().await;
}

/// A recreate with no turn to continue does not connect to the runner.
#[tokio::test]
async fn a_recreate_without_a_waiting_turn_does_not_connect() {
    let s = Server::new().await;
    let ws = s.workspace("alice", "team").await;
    let row = s.app.state.db.get_workspace(&ws).await.unwrap().unwrap();
    let ensures = || {
        s.host
            .log()
            .iter()
            .filter(|l| l.starts_with("ensure"))
            .count()
    };
    let before = ensures();
    s.app.state.hooks.recreate(&row).await.unwrap();
    tokio::time::sleep(Duration::from_millis(400)).await;
    assert_eq!(ensures(), before);
    s.app.shutdown().await;
}

#[tokio::test]
async fn a_question_without_an_answer_is_in_the_continue_prompt() {
    let s = Server::new().await;
    let (ws, sid) = working_session(&s, "ui").await;
    s.wait_status("alice", &sid, "waiting_ui").await;
    restart_runner(&s, &ws).await;
    let sent = wait_continue_prompts(&s, &sid, 1).await;
    assert!(
        sent[0].contains("the question got no answer"),
        "{}",
        sent[0]
    );
    s.app.shutdown().await;
}

#[tokio::test]
async fn the_setting_off_keeps_the_session_stopped_until_the_button() {
    let s = Server::new().await;
    let (ws, sid) = working_session(&s, "long").await;
    let (st, v) = s
        .patch(
            "alice",
            &format!("/workspaces/{ws}"),
            json!({"auto_continue": false}),
        )
        .await;
    assert_eq!(st, StatusCode::OK, "{v}");
    assert_eq!(v["auto_continue"], false);
    s.wait_status("alice", &sid, "running").await;
    restart_runner(&s, &ws).await;
    let v = s.wait_status("alice", &sid, "stopped").await;
    assert_eq!(v["interruption"]["continue_state"], "manual", "{v}");
    // The old process can end before the new runner answers. Both are a loss.
    let reason = v["interruption"]["reason"].as_str().unwrap().to_owned();
    assert!(
        reason == "unknown_session" || reason == "process_exit",
        "{reason}"
    );
    tokio::time::sleep(Duration::from_millis(400)).await;
    assert!(continue_prompts(&s, &sid).await.is_empty());
    // The button continues the turn once. A second press finds nothing to continue.
    let (st, v) = s
        .post("alice", &format!("/sessions/{sid}/continue"), json!({}))
        .await;
    assert_eq!(st, StatusCode::OK, "{v}");
    assert_eq!(continue_prompts(&s, &sid).await.len(), 1);
    s.wait_status("alice", &sid, "idle").await;
    let (st, _) = s
        .post("alice", &format!("/sessions/{sid}/continue"), json!({}))
        .await;
    assert_eq!(st, StatusCode::CONFLICT);
    s.app.shutdown().await;
}

#[tokio::test]
async fn a_user_stop_cancels_a_continue_that_waits() {
    let s = Server::new().await;
    let (ws, sid) = working_session(&s, "long").await;
    s.patch(
        "alice",
        &format!("/workspaces/{ws}"),
        json!({"auto_continue": false}),
    )
    .await;
    s.wait_status("alice", &sid, "running").await;
    restart_runner(&s, &ws).await;
    s.wait_status("alice", &sid, "stopped").await;
    // The stop of the user: the abort fails (no process), but the record is gone first.
    let _ = s
        .post("alice", &format!("/sessions/{sid}/abort"), json!({}))
        .await;
    let (_, v) = s.get("alice", &format!("/sessions/{sid}")).await;
    assert!(v.get("interruption").is_none(), "{v}");
    let (st, _) = s
        .post("alice", &format!("/sessions/{sid}/continue"), json!({}))
        .await;
    assert_eq!(st, StatusCode::CONFLICT);
    s.app.shutdown().await;
}

#[tokio::test]
async fn a_second_loss_in_the_first_60_seconds_is_not_continued() {
    let s = Server::new().await;
    let (ws, sid) = working_session(&s, "long").await;
    s.wait_status("alice", &sid, "running").await;
    restart_runner(&s, &ws).await;
    wait_continue_prompts(&s, &sid, 1).await;
    s.wait_status("alice", &sid, "idle").await;
    // A new long turn, and a new loss right after the continue.
    let (st, _) = s
        .post(
            "alice",
            &format!("/sessions/{sid}/prompt"),
            json!({"text": "long", "behavior": "prompt"}),
        )
        .await;
    assert_eq!(st, StatusCode::OK);
    s.wait_status("alice", &sid, "running").await;
    restart_runner(&s, &ws).await;
    let v = s.wait_status("alice", &sid, "stopped").await;
    assert_eq!(v["interruption"]["continue_state"], "manual", "{v}");
    tokio::time::sleep(Duration::from_millis(400)).await;
    assert_eq!(continue_prompts(&s, &sid).await.len(), 1);
    s.app.shutdown().await;
}

#[tokio::test]
async fn a_server_restart_after_the_loss_still_continues_the_turn() {
    // The first server records the loss and stops before a runner is ready.
    let first = Server::new().await;
    let ws = first.workspace("alice", "team").await;
    let project = first.project("alice", &ws, "app").await;
    let a = first
        .session("alice", &project, json!({"mode": "checkout"}))
        .await;
    let a = a["id"].as_str().unwrap().to_owned();
    first.wait_status("alice", &a, "idle").await;
    let db = first.app.state.db.clone();
    first.app.shutdown().await;
    first.host.halt(&ws).await;
    db.update_session(
        &a,
        perry_server::db::UpdateSession {
            status: Some(perry_server::db::SessionStatus::Running),
            ..Default::default()
        },
    )
    .await
    .unwrap();
    let row = db
        .record_interruption(&a, "restart")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(row.continue_state.as_deref(), Some("pending"));

    // The second server starts. Its runner is new. It continues the turn.
    let dir = TempDir::new().unwrap();
    let ws2 = ws.clone();
    let second = Server::with_db(Some((db, dir)), move |host| {
        *host.initial.lock().unwrap() = vec![ws2];
    })
    .await;
    let sent = wait_continue_prompts(&second, &a, 1).await;
    assert!(sent[0].starts_with("[Perry]"));
    second.wait_status("alice", &a, "idle").await;
    tokio::time::sleep(Duration::from_millis(400)).await;
    assert_eq!(continue_prompts(&second, &a).await.len(), 1);
    second.app.shutdown().await;
}
