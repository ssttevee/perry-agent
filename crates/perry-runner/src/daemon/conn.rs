//! One server connection: handshake, request dispatch and replies.

use std::collections::HashMap;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use futures_util::{SinkExt, StreamExt};
use perry_protocol::rest::UiResponse;
use perry_protocol::runner::{MAX_LINK_MESSAGE_BYTES, RunnerToServer, ServerToRunner};
use perry_protocol::{RUNNER_PROTOCOL_VERSION, RequestId, SessionId};
use serde_json::{Value, json};
use subtle::ConstantTimeEq;
use tokio::sync::mpsc;
use tokio_tungstenite::tungstenite::Message;

use super::forward::{self, Ctrl, Start};
use super::{OpError, State, fs, git_ops, layer_ops, secret_ops};
use crate::backend::SessionConfig;
use crate::commands;
use crate::error::Error;

/// Capacity of the outgoing queue of a connection.
const OUT_QUEUE: usize = 4096;

/// What the tasks of a connection share.
struct Core {
    state: Arc<State>,
    /// The generation of this connection. A newer connection makes it stale.
    generation: u64,
    out: mpsc::Sender<RunnerToServer>,
    forwarders: Mutex<HashMap<SessionId, mpsc::UnboundedSender<Ctrl>>>,
    /// The terminals that this connection watches.
    watched: super::terminal_ops::Watched,
}

enum Frame {
    Msg(Box<ServerToRunner>),
    /// A frame that does not parse. `id` is the request ID when the frame has one.
    Bad(String, Option<RequestId>),
    Closed,
}

async fn next_frame<S>(read: &mut S) -> Frame
where
    S: futures_util::Stream<Item = Result<Message, tokio_tungstenite::tungstenite::Error>> + Unpin,
{
    loop {
        match read.next().await {
            None | Some(Ok(Message::Close(_))) => return Frame::Closed,
            Some(Err(e)) => {
                tracing::warn!(error = %e, "the link to the server failed while reading");
                return Frame::Closed;
            }
            Some(Ok(Message::Text(text))) => {
                return match serde_json::from_str::<ServerToRunner>(text.as_str()) {
                    Ok(m) => Frame::Msg(Box::new(m)),
                    Err(e) => Frame::Bad(e.to_string(), request_id_of(text.as_str())),
                };
            }
            Some(Ok(Message::Binary(_))) => {
                return Frame::Bad("binary frames are not used".into(), None);
            }
            // Ping and pong frames are handled by the WebSocket layer.
            Some(Ok(_)) => {}
        }
    }
}

/// The `id` of a request frame that does not parse. An older runner ignores such a frame, so
/// the server would wait for its timeout. This runner answers at once.
fn request_id_of(text: &str) -> Option<RequestId> {
    let value: serde_json::Value = serde_json::from_str(text).ok()?;
    serde_json::from_value(value.get("id")?.clone()).ok()
}

fn error_msg(id: Option<RequestId>, e: OpError) -> RunnerToServer {
    RunnerToServer::Error {
        id,
        code: e.code,
        message: e.message,
    }
}

/// The limits for reading from the link. A message that the other side sends is not larger than
/// [`MAX_LINK_MESSAGE_BYTES`] if it follows the rule. The limit here is higher, so that a peer
/// without the rule does not close the link (WI-136).
fn link_config() -> tokio_tungstenite::tungstenite::protocol::WebSocketConfig {
    crate::link::websocket_config()
}

/// Handle one TCP connection from the first byte to the end.
pub(super) async fn handle(state: Arc<State>, stream: tokio::net::TcpStream, peer: SocketAddr) {
    if serve_healthz(&stream, state.config.hello_timeout).await {
        return;
    }
    let ws = match tokio_tungstenite::accept_async_with_config(stream, Some(link_config())).await {
        Ok(ws) => ws,
        Err(e) => {
            tracing::debug!(%peer, error = %e, "WebSocket handshake failed");
            return;
        }
    };
    let (mut sink, mut read) = ws.split();

    // The handshake: `hello` within the deadline.
    let hello = tokio::time::timeout(state.config.hello_timeout, next_frame(&mut read)).await;
    let reject = |code: &str, message: &str| {
        serde_json::to_string(&RunnerToServer::Error {
            id: None,
            code: code.to_owned(),
            message: message.to_owned(),
        })
        .expect("error message serializes")
    };
    match hello {
        Ok(Frame::Msg(m)) => match *m {
            ServerToRunner::Hello { token, protocol } => {
                let ok: bool = token.as_bytes().ct_eq(state.config.token.as_bytes()).into();
                if !ok {
                    tracing::warn!(%peer, "connection rejected: wrong token");
                    let _ = sink
                        .send(Message::text(reject("unauthorized", "wrong token")))
                        .await;
                    return;
                }
                if protocol != RUNNER_PROTOCOL_VERSION {
                    tracing::warn!(%peer, protocol, "connection rejected: protocol version");
                    let _ = sink
                        .send(Message::text(reject(
                            "protocol_mismatch",
                            &format!("this runner speaks protocol {RUNNER_PROTOCOL_VERSION}"),
                        )))
                        .await;
                    return;
                }
            }
            _ => {
                let _ = sink
                    .send(Message::text(reject("hello_required", "send hello first")))
                    .await;
                return;
            }
        },
        Ok(Frame::Bad(..)) => {
            let _ = sink
                .send(Message::text(reject("bad_message", "send hello first")))
                .await;
            return;
        }
        Ok(Frame::Closed) => return,
        Err(_) => {
            tracing::warn!(%peer, "connection rejected: no hello in time");
            let _ = sink
                .send(Message::text(reject("hello_timeout", "no hello in time")))
                .await;
            return;
        }
    }

    // Authenticated. This connection replaces the active one.
    let mut my_generation = 0;
    state.generation.send_modify(|g| {
        *g += 1;
        my_generation = *g;
    });
    let mut generation = state.generation.subscribe();
    tracing::info!(%peer, "server connected");

    let (out_tx, mut out_rx) = mpsc::channel::<RunnerToServer>(OUT_QUEUE);
    let writer = tokio::spawn(async move {
        while let Some(msg) = out_rx.recv().await {
            let mut text = match serde_json::to_string(&msg) {
                Ok(t) => t,
                Err(e) => {
                    tracing::error!(error = %e, "cannot serialize a message");
                    continue;
                }
            };
            if text.len() > MAX_LINK_MESSAGE_BYTES {
                // A message over the frame limit of the peer would close the link and with it
                // all sessions of the workspace. Refuse it. A request gets an error. Another
                // message is lost; the sequence numbers show the gap and the server resyncs.
                tracing::error!(bytes = text.len(), "refusing a message that is too large");
                let bytes = text.len();
                let replacement = match &msg {
                    RunnerToServer::RpcResult { id, .. } => RunnerToServer::Error {
                        id: Some(*id),
                        code: "message_too_large".to_owned(),
                        message: format!(
                            "the answer has {bytes} bytes, the limit of a message is {MAX_LINK_MESSAGE_BYTES}"
                        ),
                    },
                    // The event keeps its place in the sequence. A lost event would make a
                    // gap, and a replay would send the same large event again.
                    RunnerToServer::SessionEvent {
                        session_id,
                        epoch,
                        seq,
                        event,
                        replay_of,
                    } => RunnerToServer::SessionEvent {
                        session_id: *session_id,
                        epoch: epoch.clone(),
                        seq: *seq,
                        event: json!({
                            "type": "perry_event_too_large",
                            "original_type": event.get("type"),
                            "bytes": bytes,
                        }),
                        replay_of: *replay_of,
                    },
                    // Another message is lost. It is not a request.
                    _ => continue,
                };
                text = serde_json::to_string(&replacement).expect("replacement serializes");
            }
            if sink.send(Message::text(text)).await.is_err() {
                break;
            }
        }
        let _ = sink.close().await;
    });

    state
        .delegates
        .requests()
        .attach(my_generation, out_tx.clone());
    let core = Arc::new(Core {
        state: state.clone(),
        generation: my_generation,
        out: out_tx,
        forwarders: Mutex::new(HashMap::new()),
        watched: Default::default(),
    });
    let _ = core
        .out
        .send(RunnerToServer::HelloAck {
            runner_version: env!("CARGO_PKG_VERSION").to_owned(),
            protocol: RUNNER_PROTOCOL_VERSION,
            boot_id: Some(state.boot_id.clone()),
            build: Some(crate::BUILD_ID.to_owned()),
        })
        .await;
    // Live sessions: send state and pending dialog requests.
    for key in state.supervisor.session_ids() {
        if let Ok(id) = key.parse::<SessionId>() {
            core.ensure_forwarder(id, Start::Attach);
        }
    }

    let mut workers: HashMap<SessionId, mpsc::UnboundedSender<ServerToRunner>> = HashMap::new();
    loop {
        let frame = tokio::select! {
            f = next_frame(&mut read) => f,
            changed = generation.changed() => {
                if changed.is_err() || *generation.borrow() != my_generation {
                    tracing::info!(%peer, "connection replaced by a newer one");
                    break;
                }
                continue;
            }
        };
        match frame {
            Frame::Closed => break,
            Frame::Bad(reason, id) => {
                // A request with an `id` that this runner does not know gets `unsupported`
                // at once. Other bad frames get `bad_message`.
                let e = match id {
                    Some(_) => OpError::new("unsupported", reason),
                    None => OpError::new("bad_message", reason),
                };
                let _ = core.out.send(error_msg(id, e)).await;
            }
            Frame::Msg(msg) => core.dispatch(*msg, &mut workers).await,
        }
    }
    tracing::info!(%peer, "server disconnected");
    // The open runner requests of this connection fail with `disconnected`.
    state.delegates.requests().detach(my_generation);
    // The server cancels the execs of this connection, so the open remote commands fail.
    state.delegates.execs().connection_lost(my_generation);
    // The workers end when their queues close. Then the forwarders end.
    drop(workers);
    core.watched.stop_all();
    drop(core);
    writer.abort();
}

/// Is `file` inside `dir`? The path must not have a `..` part. A file that exists must also
/// resolve (a symbolic link too) to a place inside `dir`. A file that does not exist yet is
/// fine when its path is inside `dir`.
pub(super) async fn inside_session_dir(dir: &std::path::Path, file: &std::path::Path) -> bool {
    use std::path::Component;
    if !file.starts_with(dir) || file.components().any(|c| c == Component::ParentDir) {
        return false;
    }
    match tokio::fs::canonicalize(file).await {
        Ok(real) => match tokio::fs::canonicalize(dir).await {
            Ok(real_dir) => real.starts_with(real_dir),
            Err(_) => false,
        },
        Err(e) => e.kind() == std::io::ErrorKind::NotFound,
    }
}

/// The values of a `start_session` request, without the ids.
struct StartParams {
    cwd: String,
    pi_session_file: Option<String>,
    model: Option<String>,
    env: std::collections::BTreeMap<String, String>,
    delegate: bool,
    fork_from: Option<String>,
    side_chat_of: Option<perry_protocol::runner::SideChatOf>,
}

/// The pi commands that answer only when they end, and that can take a long time.
const SLOW_RPCS: [&str; 2] = ["compact", "bash"];

fn is_slow_rpc(command: &Value) -> bool {
    command
        .get("type")
        .and_then(Value::as_str)
        .is_some_and(|t| SLOW_RPCS.contains(&t))
}

fn session_of(msg: &ServerToRunner) -> Option<SessionId> {
    match msg {
        ServerToRunner::StartSession { session_id, .. }
        | ServerToRunner::StopSession { session_id, .. }
        | ServerToRunner::Rpc { session_id, .. }
        | ServerToRunner::UiResponse { session_id, .. }
        | ServerToRunner::RemoveSession { session_id, .. }
        | ServerToRunner::ReloadSession { session_id, .. }
        | ServerToRunner::ForkSession { session_id, .. }
        | ServerToRunner::Resync { session_id, .. } => Some(*session_id),
        _ => None,
    }
}

impl Core {
    async fn reply(&self, id: RequestId, result: Result<RunnerToServer, OpError>) {
        let msg = result.unwrap_or_else(|e| error_msg(Some(id), e));
        let _ = self.out.send(msg).await;
    }

    async fn dispatch(
        self: &Arc<Self>,
        msg: ServerToRunner,
        workers: &mut HashMap<SessionId, mpsc::UnboundedSender<ServerToRunner>>,
    ) {
        // The runner needs the directory of a session for snapshots (remote commands).
        if let ServerToRunner::StartSession {
            session_id, cwd, ..
        }
        | ServerToRunner::ForkSession {
            session_id, cwd, ..
        } = &msg
        {
            self.state
                .delegates
                .execs()
                .set_cwd(*session_id, std::path::Path::new(cwd));
        }
        if let Some(sid) = session_of(&msg) {
            let worker = workers
                .entry(sid)
                .or_insert_with(|| self.clone().spawn_worker());
            if let Err(rejected) = worker.send(msg) {
                // The worker ended (it should not). Start a new one.
                let worker = self.clone().spawn_worker();
                let _ = worker.send(rejected.0);
                workers.insert(sid, worker);
            }
            return;
        }
        match msg {
            ServerToRunner::Hello { .. } => {
                let e = OpError::new("unexpected_hello", "the connection is already open");
                let _ = self.out.send(error_msg(None, e)).await;
            }
            ServerToRunner::Ping { id } => {
                let _ = self.out.send(RunnerToServer::Pong { id }).await;
            }
            ServerToRunner::ExecOutput { .. }
            | ServerToRunner::ExecExit { .. }
            | ServerToRunner::ExecResultChunk { .. }
            | ServerToRunner::ExecFailed { .. } => {
                // The reader only passes the message on. It never waits.
                self.state.delegates.execs().on_message(msg);
            }
            ServerToRunner::ExecutorSync {
                id,
                session_id,
                executor_id,
            } => {
                // A terminal on an executor: sync a snapshot, then answer.
                let core = self.clone();
                tokio::spawn(async move {
                    let result = core
                        .state
                        .delegates
                        .execs()
                        .sync_executor(session_id, &executor_id.to_string())
                        .await
                        .map(|()| RunnerToServer::Ack { id })
                        .map_err(|e| OpError::new(e.code, e.message));
                    core.reply(id, result).await;
                });
            }
            ServerToRunner::Response { rid, result } => {
                // The reader only passes the answer on. It never waits.
                if !self.state.delegates.requests().resolve(&rid, result) {
                    tracing::debug!(%rid, "response for an unknown runner request");
                }
            }
            ServerToRunner::Git { id, op } => {
                let core = self.clone();
                tokio::spawn(async move {
                    let result = git_ops::run(&core.state.git, op)
                        .await
                        .map(|result| RunnerToServer::GitResult { id, result });
                    core.reply(id, result).await;
                });
            }
            ServerToRunner::Fs { id, cwd, op } => {
                let core = self.clone();
                tokio::spawn(async move {
                    let result = fs::run(&core.state.git, cwd, op)
                        .await
                        .map(|result| RunnerToServer::FsResult { id, result });
                    core.reply(id, result).await;
                });
            }
            ServerToRunner::WriteLayers { id, files } => {
                let core = self.clone();
                tokio::spawn(async move {
                    let _guard = core.state.layers_lock.lock().await;
                    // Bump the cache generation before the write too: a pi start that runs
                    // during the write must not trust a discovery result (WI-059).
                    core.state.extensions.clear();
                    let root = core.state.config.ws_root.clone();
                    let (result, changed) = tokio::task::spawn_blocking(move || {
                        let before = layer_ops::startup_files(&root);
                        let result = layer_ops::write_layers(root.clone(), files);
                        (result, layer_ops::startup_files(&root) != before)
                    })
                    .await
                    .unwrap_or_else(|e| (Err(OpError::new("internal", e.to_string())), false));
                    if changed {
                        core.state.supervisor.config_changed();
                    }
                    let result = result.map(|()| RunnerToServer::Ack { id });
                    core.state.models.clear();
                    core.state.commands.clear();
                    core.state.extensions.clear();
                    core.reply(id, result).await;
                });
            }
            ServerToRunner::SetSshKeys {
                id,
                keys,
                unlock_ttl_secs,
            } => {
                let core = self.clone();
                tokio::spawn(async move {
                    let ttl = std::time::Duration::from_secs(unlock_ttl_secs);
                    let result = core.state.ssh.set_workspace_keys(keys, ttl).await;
                    core.reply(id, ssh_result(id, result)).await;
                });
            }
            ServerToRunner::SetSessionSshKeys {
                id,
                session_id,
                keys,
            } => {
                let core = self.clone();
                tokio::spawn(async move {
                    let result = core.state.ssh.set_session_keys(session_id, keys).await;
                    core.reply(id, ssh_result(id, result)).await;
                });
            }
            ServerToRunner::SyncConfig {
                id,
                layers,
                secrets,
                env,
            } => {
                let core = self.clone();
                tokio::spawn(async move {
                    let _guard = core.state.layers_lock.lock().await;
                    core.state.extensions.clear();
                    // A new environment makes the pi processes stale too: a new process is
                    // the only way to change the environment of a process.
                    let env_changed = core.state.env_settings.set(env);
                    let root = core.state.config.ws_root.clone();
                    let (result, changed) = tokio::task::spawn_blocking(move || {
                        let before = layer_ops::startup_files(&root);
                        let result = layer_ops::sync_config(root.clone(), layers, secrets);
                        (result, layer_ops::startup_files(&root) != before)
                    })
                    .await
                    .unwrap_or_else(|e| (Err(OpError::new("internal", e.to_string())), false));
                    // Mark the sessions before the answer: a prompt that follows the answer
                    // then starts a fresh process (an idle one restarts first).
                    if changed || env_changed {
                        core.state.supervisor.config_changed();
                    }
                    let result = result.map(|()| RunnerToServer::Ack { id });
                    core.state.models.clear();
                    core.state.commands.clear();
                    core.state.extensions.clear();
                    core.reply(id, result).await;
                });
            }
            ServerToRunner::SyncDotfiles { id, files } => {
                let core = self.clone();
                tokio::spawn(async move {
                    // The layers lock also orders the dotfile writes with the config pushes.
                    let _guard = core.state.layers_lock.lock().await;
                    let ws_root = core.state.config.ws_root.clone();
                    let home = core.state.config.home_dir.clone();
                    let known_hosts = core.state.config.known_hosts_default.clone();
                    let result = match home {
                        // No home and nothing to write: there is nothing to do.
                        None if files.is_empty() => Ok(()),
                        None => Err(OpError::new(
                            "dotfiles_failed",
                            "the runner has no home folder (HOME)",
                        )),
                        Some(home) => tokio::task::spawn_blocking(move || {
                            super::dotfiles::sync(&home, &ws_root, known_hosts.as_deref(), files)
                        })
                        .await
                        .unwrap_or_else(|e| Err(OpError::new("internal", e.to_string()))),
                    };
                    core.reply(id, result.map(|()| RunnerToServer::Ack { id }))
                        .await;
                });
            }
            ServerToRunner::ChatDir { id, op } => {
                let core = self.clone();
                tokio::spawn(async move {
                    let root = core.state.config.ws_root.clone();
                    let result =
                        tokio::task::spawn_blocking(move || super::chat_dir::run(&root, op))
                            .await
                            .unwrap_or_else(|e| Err(OpError::new("internal", e.to_string())))
                            .map(|()| RunnerToServer::Ack { id });
                    core.reply(id, result).await;
                });
            }
            ServerToRunner::Attachment { id, op } => {
                let core = self.clone();
                tokio::spawn(async move {
                    let root = core.state.config.ws_root.clone();
                    let result =
                        tokio::task::spawn_blocking(move || super::attachment_ops::run(&root, op))
                            .await
                            .unwrap_or_else(|e| Err(OpError::new("internal", e.to_string())))
                            .map(|()| RunnerToServer::Ack { id });
                    core.reply(id, result).await;
                });
            }
            ServerToRunner::ImportSession { id, op } => {
                let core = self.clone();
                tokio::spawn(async move {
                    let root = core.state.config.ws_root.clone();
                    let session_dir = core.state.config.session_dir();
                    let result = tokio::task::spawn_blocking(move || {
                        super::import_ops::run(&root, &session_dir, op)
                    })
                    .await
                    .unwrap_or_else(|e| Err(OpError::new("internal", e.to_string())))
                    .map(|out| match out {
                        super::import_ops::Output::Ack => RunnerToServer::Ack { id },
                        super::import_ops::Output::Imported {
                            pi_session_id,
                            pi_session_file,
                        } => RunnerToServer::SessionImported {
                            id,
                            pi_session_id,
                            pi_session_file,
                        },
                    });
                    core.reply(id, result).await;
                });
            }
            ServerToRunner::Models { id, cwd } => {
                let core = self.clone();
                tokio::spawn(async move {
                    let config = &core.state.config;
                    let env = core.state.env_settings.resolve();
                    let result = core
                        .state
                        .models
                        .models(
                            &config.pi_bin,
                            &config.agent_dir(),
                            std::path::Path::new(&cwd),
                            config.delegate_extension.as_deref(),
                            &env,
                        )
                        .await
                        .map(|models| RunnerToServer::ModelsResult { id, models })
                        .map_err(|e| OpError::new("models_failed", e.to_string()));
                    core.reply(id, result).await;
                });
            }
            ServerToRunner::Commands { id, cwd } => {
                let core = self.clone();
                tokio::spawn(async move {
                    let config = &core.state.config;
                    let env = core.state.env_settings.resolve();
                    let result = crate::slash_commands::cached(
                        &core.state.commands,
                        &config.pi_bin,
                        &config.agent_dir(),
                        std::path::Path::new(&cwd),
                        config.delegate_extension.as_deref(),
                        &env,
                    )
                    .await
                    .map(|commands| RunnerToServer::CommandsResult { id, commands })
                    .map_err(|e| OpError::new("commands_failed", e.to_string()));
                    core.reply(id, result).await;
                });
            }
            ServerToRunner::Extensions { id, cwd } => {
                let core = self.clone();
                tokio::spawn(async move {
                    let result = crate::extensions::cached(
                        &core.state.extensions,
                        &core.state.discovery,
                        std::path::Path::new(&cwd),
                    )
                    .await
                    .map(|info| RunnerToServer::ExtensionsResult { id, info })
                    .map_err(|e| OpError::new("extensions_failed", e.to_string()));
                    core.reply(id, result).await;
                });
            }
            ServerToRunner::ReadExport { id, session_id } => {
                let core = self.clone();
                tokio::spawn(async move {
                    let result = super::export_ops::read(&core.state.config.ws_root, session_id)
                        .await
                        .map(|html| RunnerToServer::ExportResult { id, html });
                    core.reply(id, result).await;
                });
            }
            ServerToRunner::ReadThreadFile {
                id,
                file,
                status,
                before,
                limit,
                max_chars_per_item,
            } => {
                let core = self.clone();
                tokio::spawn(async move {
                    let query = crate::side_chat::ReadQuery {
                        before,
                        limit,
                        max_chars_per_item,
                    };
                    let result = super::thread_ops::read(
                        &core.state.config.session_dir(),
                        &file,
                        &status,
                        &query,
                    )
                    .await
                    .map(|page| RunnerToServer::ThreadFileResult { id, page });
                    core.reply(id, result).await;
                });
            }
            ServerToRunner::SearchThreadFiles {
                id,
                query,
                files,
                limit,
            } => {
                let core = self.clone();
                tokio::spawn(async move {
                    let result = super::thread_ops::search(
                        &core.state.config.session_dir(),
                        &query,
                        files,
                        limit as usize,
                        super::thread_ops::SEARCH_BUDGET,
                    )
                    .await
                    .map(|(hits, incomplete)| {
                        RunnerToServer::ThreadFilesSearchResult {
                            id,
                            hits,
                            incomplete,
                        }
                    });
                    core.reply(id, result).await;
                });
            }
            ServerToRunner::ReadWorkspaceFiles {
                id,
                root,
                path,
                query,
                offset,
                limit,
            } => {
                let core = self.clone();
                tokio::spawn(async move {
                    let result = crate::workspace_files::run_in(
                        &core.state.config.ws_root,
                        &root,
                        &path,
                        query.as_deref(),
                        offset,
                        limit,
                        crate::workspace_files::SEARCH_BUDGET,
                    )
                    .await
                    .map(|result| RunnerToServer::WorkspaceFilesResult { id, result });
                    core.reply(id, result).await;
                });
            }
            ServerToRunner::PiSchemas { id } => {
                let core = self.clone();
                tokio::spawn(async move {
                    let pi_bin = core.state.config.pi_bin.clone();
                    let result =
                        tokio::task::spawn_blocking(move || super::pi_schemas::read(id, &pi_bin))
                            .await
                            .unwrap_or_else(|e| Err(OpError::new("internal", e.to_string())));
                    core.reply(id, result).await;
                });
            }
            ServerToRunner::ListProviderModels {
                id,
                base_url,
                api_key,
            } => {
                let core = self.clone();
                tokio::spawn(async move {
                    let result =
                        super::provider_models::list(id, base_url, api_key.map(|k| k.0)).await;
                    core.reply(id, result).await;
                });
            }
            ServerToRunner::TerminalOpen {
                id,
                terminal_id,
                session_id,
                cwd,
                cols,
                rows,
                title,
                created_by,
                created_at,
            } => {
                let core = self.clone();
                tokio::spawn(async move {
                    let terminals = core.state.terminals.clone();
                    let meta = crate::terminal::TerminalMeta {
                        title: title.unwrap_or_default(),
                        created_by,
                        created_at: created_at.unwrap_or_default(),
                        env: {
                            // The agent of the session (WI-164). It wins over the settings.
                            let mut env = core.state.env_settings.resolve();
                            env.extend(
                                core.state
                                    .ssh
                                    .env_for(Some(session_id), crate::ssh::ProcKind::Terminal),
                            );
                            env
                        },
                    };
                    let result = tokio::task::spawn_blocking(move || {
                        terminals.open_with(
                            terminal_id,
                            session_id,
                            std::path::Path::new(&cwd),
                            cols,
                            rows,
                            meta,
                        )
                    })
                    .await
                    .unwrap_or_else(|e| {
                        Err(crate::terminal::TerminalError {
                            code: "internal",
                            message: e.to_string(),
                        })
                    })
                    .map(|()| RunnerToServer::Ack { id })
                    .map_err(OpError::from);
                    core.reply(id, result).await;
                });
            }
            ServerToRunner::TerminalList { id } => {
                let terminals = self.state.terminals.list();
                self.reply(id, Ok(RunnerToServer::TerminalListResult { id, terminals }))
                    .await;
            }
            ServerToRunner::TerminalInput { terminal_id, data } => {
                match super::terminal_ops::input_bytes(&data) {
                    Some(bytes) => {
                        if let Err(e) = self.state.terminals.input(terminal_id, &bytes) {
                            tracing::debug!(%terminal_id, error = %e, "terminal input dropped");
                        }
                    }
                    None => tracing::debug!(%terminal_id, "terminal input is not base64"),
                }
            }
            ServerToRunner::TerminalResize {
                terminal_id,
                cols,
                rows,
            } => {
                if let Err(e) = self.state.terminals.resize(terminal_id, cols, rows) {
                    tracing::debug!(%terminal_id, error = %e, "terminal resize dropped");
                }
            }
            ServerToRunner::TerminalClose { id, terminal_id } => {
                self.state
                    .terminals
                    .close(terminal_id, perry_protocol::TerminalExitReason::Closed);
                self.reply(id, Ok(RunnerToServer::Ack { id })).await;
            }
            ServerToRunner::TerminalSubscribe { id, terminal_id } => {
                let terminals = &self.state.terminals;
                let r = if self.watched.is_watching(terminal_id) {
                    terminals
                        .replay(terminal_id)
                        .map(|replay| super::terminal_ops::replay_msg(id, terminal_id, &replay))
                } else {
                    terminals
                        .subscribe(terminal_id)
                        .map(|(replay, subscription)| {
                            // The forwarder sends the replay (the answer), then the live
                            // output. Nothing more to send here.
                            self.watched.start(
                                self.out.clone(),
                                id,
                                terminal_id,
                                replay,
                                subscription,
                            );
                            RunnerToServer::Ack { id }
                        })
                };
                match r {
                    // A new replay of a watched terminal.
                    Ok(msg @ RunnerToServer::TerminalReplay { .. }) => {
                        let _ = self.out.send(msg).await;
                    }
                    // The forwarder answers.
                    Ok(_) => {}
                    Err(e) => self.reply(id, Err(OpError::from(e))).await,
                }
            }
            ServerToRunner::TerminalUnsubscribe { id, terminal_id } => {
                self.watched.stop(terminal_id);
                self.reply(id, Ok(RunnerToServer::Ack { id })).await;
            }
            // Session messages went to a worker above.
            _ => {}
        }
    }

    /// A worker runs the requests of one session in order.
    fn spawn_worker(self: Arc<Self>) -> mpsc::UnboundedSender<ServerToRunner> {
        let (tx, mut rx) = mpsc::unbounded_channel::<ServerToRunner>();
        tokio::spawn(async move {
            while let Some(msg) = rx.recv().await {
                let Some(sid) = session_of(&msg) else {
                    continue;
                };
                // Requests of one session run one at a time, also across connections.
                let lock = self.state.session_lock(&sid.to_string());
                let _guard = lock.lock().await;
                // A request that a replaced connection queued must not run.
                // Its caller sees the disconnect and decides again.
                if *self.state.generation.borrow() != self.generation {
                    tracing::debug!("dropping a queued request of a replaced connection");
                    continue;
                }
                if matches!(&msg, ServerToRunner::Rpc { command, .. } if is_slow_rpc(command)) {
                    let ServerToRunner::Rpc {
                        id,
                        session_id,
                        command,
                    } = msg
                    else {
                        continue;
                    };
                    // A long command (a compaction, a user bash) must not block the worker:
                    // `abort` and `abort_bash` of the same session come after it. The command
                    // is counted as in flight and sent before the next request runs.
                    self.start_slow_rpc(id, session_id, command).await;
                    continue;
                }
                self.handle_session_msg(msg).await;
            }
        });
        tx
    }

    /// Start a slow pi command and answer in a task. The supervisor counts the command as in
    /// flight before this returns, so a later `reload` or idle stop sees it. The command goes
    /// to pi in the task, so a later request of the same session can pass it only after the
    /// task has the process.
    async fn start_slow_rpc(
        self: &Arc<Self>,
        id: RequestId,
        session_id: SessionId,
        command: Value,
    ) {
        let key = session_id.to_string();
        let mark = self.state.supervisor.watermark_with_queue(&key).ok();
        let pending = self.state.supervisor.send_deferred(&key, command).await;
        let response = match pending {
            Ok(response) => response,
            Err(e) => {
                self.reply(id, Err(OpError::from(e))).await;
                return;
            }
        };
        // Poll once here: the first poll writes the command to pi. So the command reaches pi
        // before the next request of this session, an `abort_bash` for example.
        let mut response = response;
        let first =
            std::future::poll_fn(|cx| std::task::Poll::Ready(response.as_mut().poll(cx))).await;
        let core = self.clone();
        tokio::spawn(async move {
            let r = match first {
                std::task::Poll::Ready(r) => r,
                std::task::Poll::Pending => response.await,
            }
            .map(|response| RunnerToServer::RpcResult {
                id,
                session_id,
                response,
                epoch: mark.as_ref().map(|(e, _, _)| e.clone()),
                last_seq: mark.as_ref().map(|(_, s, _)| *s),
                queue: None,
            })
            .map_err(OpError::from);
            core.reply(id, r).await;
        });
    }

    /// Start a forwarder for a session unless a live one exists.
    fn ensure_forwarder(&self, id: SessionId, start: Start) {
        let mut map = self.forwarders.lock().expect("forwarders lock");
        if map.get(&id).is_some_and(|tx| !tx.is_closed()) {
            return;
        }
        let tx = forward::spawn(self.state.clone(), self.out.clone(), id, start);
        map.insert(id, tx);
    }

    fn forwarder(&self, id: SessionId) -> Option<mpsc::UnboundedSender<Ctrl>> {
        self.forwarders
            .lock()
            .expect("forwarders lock")
            .get(&id)
            .filter(|tx| !tx.is_closed())
            .cloned()
    }

    async fn handle_session_msg(&self, msg: ServerToRunner) {
        match msg {
            ServerToRunner::StartSession {
                id,
                session_id,
                cwd,
                pi_session_file,
                model,
                env,
                delegate,
                fork_from,
                side_chat_of,
            } => {
                let params = StartParams {
                    cwd,
                    pi_session_file,
                    model,
                    env,
                    delegate,
                    fork_from,
                    side_chat_of,
                };
                let r = self.start_session(id, session_id, params).await;
                self.reply(id, r).await;
            }
            ServerToRunner::ForkSession {
                id,
                session_id,
                cwd,
                parent_pi_session_file,
                entry_id,
                model,
                env,
            } => {
                let r = self
                    .fork_session(
                        id,
                        session_id,
                        super::fork_ops::ForkParams {
                            cwd,
                            parent_pi_session_file,
                            entry_id,
                            model,
                            env,
                        },
                    )
                    .await;
                self.reply(id, r).await;
            }
            ServerToRunner::StopSession { id, session_id } => {
                let r = self
                    .state
                    .supervisor
                    .stop_session(&session_id.to_string())
                    .await
                    .map(|()| RunnerToServer::Ack { id })
                    .map_err(OpError::from);
                self.reply(id, r).await;
            }
            ServerToRunner::ReloadSession { id, session_id } => {
                let r = self
                    .state
                    .supervisor
                    .reload(&session_id.to_string())
                    .await
                    .map(|()| RunnerToServer::Ack { id })
                    .map_err(OpError::from);
                self.reply(id, r).await;
            }
            ServerToRunner::Rpc {
                id,
                session_id,
                mut command,
            } => {
                // A prompt can carry links (WI-072). Keep them for the extension. Pi never
                // gets the key.
                let links = crate::links::take_context(&mut command)
                    .filter(|_| command.get("type").and_then(Value::as_str) == Some("prompt"));
                let delivery_id = links.as_ref().map(|m| m.delivery_id.clone());
                if let Some(context) = links {
                    self.state.delegates.set_links(session_id, context);
                }
                // A prompt can be a message from a linked workspace (WI-143). The extension
                // command reads the context. Pi never gets the key.
                let message = crate::workspace_messages::take_context(&mut command)
                    .filter(|_| command.get("type").and_then(Value::as_str) == Some("prompt"));
                let message_id = message.as_ref().map(|m| m.delivery_id.clone());
                if let Some(context) = message {
                    self.state
                        .delegates
                        .set_workspace_message(session_id, context);
                }
                // Read the position of the event stream before the command runs. Events
                // after it can be in the response, but no event is missed.
                // For `get_entries` the mark also has the pi queue at that position.
                let wants_queue =
                    command.get("type").and_then(Value::as_str) == Some("get_entries");
                // A request for one page of the history (WI-136). Pi does not get the keys.
                let page = crate::entries_page::take_request(&mut command);
                let key = session_id.to_string();
                // A command that can change the history drops the cached answer. The reads
                // (`get_*`) keep it. Events also drop it: see the mark below.
                let kind = command.get("type").and_then(Value::as_str).unwrap_or("");
                if !kind.starts_with("get_") {
                    self.state.entries_cache.invalidate(&key);
                }
                let mark = self.state.supervisor.watermark_with_queue(&key).ok();
                let (sent, mark) = self.entries_rpc(session_id, command, page, mark).await;
                if let Some(delivery_id) = &delivery_id {
                    // Pi did not take the prompt: the links do not belong to a run.
                    let taken = sent
                        .as_ref()
                        .is_ok_and(|r| r.get("success").and_then(Value::as_bool) != Some(false));
                    if !taken {
                        self.state.delegates.clear_links(session_id, delivery_id);
                    }
                }
                if let Some(message_id) = &message_id {
                    let taken = sent
                        .as_ref()
                        .is_ok_and(|r| r.get("success").and_then(Value::as_bool) != Some(false));
                    if !taken {
                        self.state
                            .delegates
                            .clear_workspace_message(session_id, message_id);
                    }
                }
                let r = sent.map(|response| RunnerToServer::RpcResult {
                    id,
                    session_id,
                    response,
                    epoch: mark.as_ref().map(|(e, _, _)| e.clone()),
                    last_seq: mark.as_ref().map(|(_, s, _)| *s),
                    queue: mark
                        .as_ref()
                        .filter(|_| wants_queue)
                        .map(|(_, _, q)| q.clone()),
                });
                self.reply(id, r).await;
            }
            ServerToRunner::UiResponse {
                id,
                session_id,
                request_id,
                response,
            } => {
                let r = self.ui_response(session_id, &request_id, &response).await;
                if r.is_ok()
                    && let Some(tx) = self.forwarder(session_id)
                {
                    let _ = tx.send(Ctrl::Refresh);
                }
                self.reply(id, r.map(|()| RunnerToServer::Ack { id })).await;
            }
            ServerToRunner::RemoveSession { id, session_id } => {
                self.state.terminals.close_session(session_id);
                self.state.entries_cache.invalidate(&session_id.to_string());
                // Drop the forwarder first, so that it does not send events of a dead entry.
                self.forwarders
                    .lock()
                    .expect("forwarders lock")
                    .remove(&session_id);
                let r = match self
                    .state
                    .supervisor
                    .remove_session(&session_id.to_string())
                    .await
                {
                    Ok(()) | Err(Error::UnknownSession(_)) => {
                        self.state.delegates.forget_session(session_id);
                        self.state.delegates.execs().remove_session(session_id);
                        Ok(RunnerToServer::Ack { id })
                    }
                    Err(e) => Err(OpError::from(e)),
                };
                self.reply(id, r).await;
            }
            ServerToRunner::Resync {
                id,
                session_id,
                since_seq,
                epoch,
            } => {
                let known = self
                    .state
                    .supervisor
                    .session_ids()
                    .contains(&session_id.to_string());
                if !known {
                    let e = OpError::from(Error::UnknownSession(session_id.to_string()));
                    self.reply(id, Err(e)).await;
                    return;
                }
                self.ensure_forwarder(session_id, Start::Attach);
                match self.forwarder(session_id) {
                    Some(tx)
                        if tx
                            .send(Ctrl::Resync {
                                id,
                                since_seq,
                                epoch,
                            })
                            .is_ok() => {}
                    _ => {
                        let e = OpError::new("internal", "the event forwarder is not running");
                        self.reply(id, Err(e)).await;
                    }
                }
            }
            _ => {}
        }
    }

    #[allow(clippy::too_many_arguments)]
    async fn start_session(
        &self,
        id: RequestId,
        session_id: SessionId,
        params: StartParams,
    ) -> Result<RunnerToServer, OpError> {
        let StartParams {
            cwd,
            pi_session_file,
            model,
            env,
            delegate,
            fork_from,
            side_chat_of,
        } = params;
        let key = session_id.to_string();
        let config = &self.state.config;
        super::export_ops::ensure_dir(&config.ws_root).await;
        let session_env = build_session_env(config, env);
        let owned_env: std::collections::BTreeSet<String> = session_env.keys().cloned().collect();
        let session_dir = config.session_dir();
        let mut session_file = pi_session_file.map(PathBuf::from);
        let mut pi_id = None;
        let mut fork_source = None;
        if session_file.is_none()
            && let Some(parent_file) = fork_from
        {
            // A side chat (design-v3 section 5). The pi session id is the Perry session id,
            // so a retry finds the file that an earlier start made, and never forks twice.
            let parent_file = PathBuf::from(parent_file);
            if !inside_session_dir(&session_dir, &parent_file).await {
                return Err(OpError::new(
                    "invalid_input",
                    "fork_from is not in the session directory",
                ));
            }
            pi_id = Some(key.clone());
            session_file = crate::pi::find_session_file(&session_dir, &key).await?;
            if session_file.is_none() {
                if tokio::fs::try_exists(&parent_file).await.unwrap_or(false) {
                    fork_source = Some(parent_file);
                } else {
                    // The parent has no content yet: the side chat starts empty.
                    tracing::info!(session = %key, "fork_from has no file, starting empty");
                }
            }
        }
        let session_config = SessionConfig {
            cwd: PathBuf::from(cwd),
            env: session_env,
            session_dir,
            session_file,
            session_id: pi_id,
            fork_from: fork_source,
            model,
            no_session: false,
            extra_args: Vec::new(),
            args_hook: Some(crate::extensions::args_hook(
                self.state.extensions.clone(),
                self.state.discovery.clone(),
                config.agent_dir().join("settings.json"),
            )),
            // The environment settings come first, then `env`, then the delegate values: the
            // server cannot set the token. The hook runs at each process start, so a restart
            // gets the new settings.
            env_hook: Some(
                self.state.ssh.hook(
                    session_id,
                    Some(
                        self.state.env_settings.hook(
                            owned_env,
                            self.state.delegates.prepare_session_of(
                                session_id,
                                delegate,
                                side_chat_of
                                    .as_ref()
                                    .map(|side| crate::side_chat::SideChatLink {
                                        parent: side.parent_session_id,
                                        parent_file: side
                                            .parent_pi_session_file
                                            .as_ref()
                                            .map(PathBuf::from),
                                        fork_entry_id: side.fork_entry_id.clone(),
                                    }),
                            ),
                        ),
                    ),
                ),
            ),
        };
        tokio::fs::create_dir_all(&session_config.session_dir)
            .await
            .map_err(|e| OpError::new("io_error", e.to_string()))?;
        let sup = &self.state.supervisor;
        match sup.create_session(&key, session_config).await {
            Ok(()) => self.ensure_forwarder(session_id, Start::FromBeginning),
            Err(Error::SessionExists(_)) => {
                // The runner knows this session (for example after a stop).
                // The new config is not used. Make sure the process runs.
                tracing::info!(session = %key, "start_session for a known session, resuming it");
                sup.send(&key, commands::get_state()).await?;
                self.ensure_forwarder(session_id, Start::Attach);
            }
            Err(e) => {
                // The start failed. A delegate entry and a token for it would stay for ever.
                self.state.delegates.forget_session(session_id);
                return Err(e.into());
            }
        }
        let status = sup.status(&key).await?;
        // The fork point of a side chat: read it before the side chat writes an entry, so it is
        // the last entry that came from the parent. The server stores the value and sends it
        // again with each later start.
        let mut fork_entry_id = None;
        if let Some(side) = &side_chat_of
            && side.fork_entry_id.is_none()
            && let Some(file) = &status.session_file
        {
            let parent_file = side.parent_pi_session_file.as_ref().map(PathBuf::from);
            fork_entry_id =
                crate::side_chat::fork_point_of_file(file, parent_file.as_deref()).await;
            self.state
                .delegates
                .set_fork_entry(session_id, fork_entry_id.clone());
        }
        Ok(RunnerToServer::SessionStarted {
            id,
            session_id,
            pi_session_id: status.pi_session_id,
            pi_session_file: status.session_file.map(|p| p.display().to_string()),
            epoch: Some(status.epoch),
            last_seq: Some(status.last_seq),
            fork_entry_id,
        })
    }

    async fn fork_session(
        &self,
        id: RequestId,
        session_id: SessionId,
        params: super::fork_ops::ForkParams,
    ) -> Result<RunnerToServer, OpError> {
        let config = &self.state.config;
        super::export_ops::ensure_dir(&config.ws_root).await;
        let env = build_session_env(config, params.env.clone());
        let forked = super::fork_ops::fork(&self.state, session_id, params, env).await?;
        self.ensure_forwarder(session_id, Start::FromBeginning);
        let sup = &self.state.supervisor;
        Ok(RunnerToServer::SessionForked {
            id,
            session_id,
            pi_session_id: forked.pi_session_id,
            pi_session_file: forked.pi_session_file,
            epoch: sup.epoch(&session_id.to_string()).ok(),
            last_seq: sup.watermark(&session_id.to_string()).ok().map(|(_, n)| n),
            text: forked.text,
        })
    }

    /// Send an RPC command. A prompt for a busy agent gets `streamingBehavior`.
    /// Run an RPC command. A `get_entries` page request uses the cache of the answers of pi
    /// (WI-137): the first page asks pi and fills the cache, and the older pages read from it
    /// while it is fresh and no event came. The answer then has the mark of the cached answer.
    async fn entries_rpc(
        &self,
        session_id: SessionId,
        command: Value,
        page: Option<crate::entries_page::PageRequest>,
        mark: Option<crate::entries_page::Mark>,
    ) -> (Result<Value, OpError>, Option<crate::entries_page::Mark>) {
        use crate::entries_page as ep;
        let key = session_id.to_string();
        let (Some(page), Some(current)) = (&page, &mark) else {
            let sent = self.rpc(session_id, command).await;
            return (sent, mark);
        };
        let cache = &self.state.entries_cache;
        if page.before.is_some()
            && let Some(snap) = cache.get(&key, std::time::Instant::now(), current)
            && let Some(response) = ep::page_of(&snap.response, page)
        {
            return (Ok(response), Some(snap.mark.clone()));
        }
        let drops = cache.drops(&key);
        let mut sent = self.rpc(session_id, command).await;
        if let Ok(response) = sent.as_mut() {
            if page.before.is_none()
                && response.get("success").and_then(Value::as_bool) == Some(true)
            {
                match cache.put(
                    &key,
                    std::mem::take(response),
                    current.clone(),
                    drops,
                    std::time::Instant::now(),
                ) {
                    Ok(snap) => {
                        // Let go of the answer when it expires, also if no one asks again.
                        let state = self.state.clone();
                        tokio::spawn(async move {
                            let ttl = state.entries_cache.ttl();
                            tokio::time::sleep(ttl + std::time::Duration::from_secs(1)).await;
                            state.entries_cache.sweep(std::time::Instant::now());
                        });
                        match ep::page_of(&snap.response, page) {
                            Some(page_response) => *response = page_response,
                            None => {
                                // Not an answer with entries. Pass it as pi sent it.
                                *response = snap.response.clone();
                                cache.invalidate(&key);
                            }
                        }
                    }
                    Err(whole) => {
                        *response = whole;
                        ep::apply(response, page);
                    }
                }
            } else {
                ep::apply(response, page);
            }
        }
        (sent, mark)
    }

    async fn rpc(&self, session_id: SessionId, mut command: Value) -> Result<Value, OpError> {
        let key = session_id.to_string();
        let sup = &self.state.supervisor;
        let kind = command.get("type").and_then(Value::as_str);
        if kind == Some("set_model") {
            // A provider that discovers its models (WI-141) can list a model that the running
            // pi did not register: pi asked the endpoint when it started. A new process asks
            // again, so restart an idle process one time and try again.
            let response = sup.send(&key, command.clone()).await?;
            if model_not_found(&response) && sup.mark_config_stale(&key) {
                tracing::info!(session = %key, "set_model: the model is not known; restarting the idle agent process");
                return Ok(sup.send(&key, command).await?);
            }
            return Ok(response);
        }
        let is_plain_prompt =
            kind == Some("prompt") && command.get("streamingBehavior").is_none_or(Value::is_null);
        if !is_plain_prompt {
            return Ok(sup.send(&key, command).await?);
        }
        if sup.status(&key).await?.busy {
            command["streamingBehavior"] = json!("followUp");
            return Ok(sup.send(&key, command).await?);
        }
        let response = sup.send(&key, command.clone()).await?;
        // The agent can become busy between the check and the send. Pi then
        // rejects the prompt and names `streamingBehavior`. Queue it.
        let rejected = response.get("success").and_then(Value::as_bool) == Some(false)
            && response
                .get("error")
                .and_then(Value::as_str)
                .is_some_and(|e| e.contains("streamingBehavior"));
        if rejected {
            command["streamingBehavior"] = json!("followUp");
            return Ok(sup.send(&key, command).await?);
        }
        Ok(response)
    }

    async fn ui_response(
        &self,
        session_id: SessionId,
        request_id: &str,
        response: &UiResponse,
    ) -> Result<(), OpError> {
        let value = match (&response.value, response.confirmed, response.cancelled) {
            (_, _, Some(true)) => commands::ui_cancelled(request_id),
            (Some(v), _, _) => commands::ui_value(request_id, v),
            (None, Some(c), _) => commands::ui_confirmed(request_id, c),
            _ => {
                return Err(OpError::new(
                    "invalid_command",
                    "send one of value, confirmed or cancelled",
                ));
            }
        };
        self.state
            .supervisor
            .ui_response(&session_id.to_string(), value)
            .await?;
        Ok(())
    }
}

/// Answer `GET /healthz` with a plain HTTP 200. Return true when the request was a health check.
///
/// The check peeks at the first bytes, so that a WebSocket handshake is not consumed.
async fn serve_healthz(stream: &tokio::net::TcpStream, wait: std::time::Duration) -> bool {
    const PREFIX: &[u8] = b"GET /healthz";
    let mut buf = [0u8; PREFIX.len()];
    let deadline = tokio::time::Instant::now() + wait;
    loop {
        match stream.peek(&mut buf).await {
            Ok(n) if n >= PREFIX.len() => break,
            Ok(0) | Err(_) => return false,
            Ok(n) if buf[..n] != PREFIX[..n] => return false,
            Ok(_) => {
                if tokio::time::Instant::now() >= deadline {
                    return false;
                }
                tokio::time::sleep(std::time::Duration::from_millis(5)).await;
            }
        }
    }
    if buf != PREFIX {
        return false;
    }
    // Read the request, so that closing the socket does not reset the connection.
    let mut request = Vec::new();
    let mut chunk = [0u8; 1024];
    let read_all = async {
        while !request.windows(4).any(|w| w == b"\r\n\r\n") && request.len() < 8192 {
            if stream.readable().await.is_err() {
                break;
            }
            match stream.try_read(&mut chunk) {
                Ok(0) => break,
                Ok(n) => request.extend_from_slice(&chunk[..n]),
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {}
                Err(_) => break,
            }
        }
    };
    let _ = tokio::time::timeout(wait, read_all).await;
    let body = "ok\n";
    let response = format!(
        "HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    let mut written = 0;
    let bytes = response.as_bytes();
    while written < bytes.len() {
        if stream.writable().await.is_err() {
            break;
        }
        match stream.try_write(&bytes[written..]) {
            Ok(n) => written += n,
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {}
            Err(_) => break,
        }
    }
    true
}

/// The environment of a pi process.
///
/// Git in the session (the bash tool of pi) uses the credential file of the runner. The
/// git variables hold the path of the file, never a secret. They win over `env`.
fn build_session_env(
    config: &super::DaemonConfig,
    env: std::collections::BTreeMap<String, String>,
) -> std::collections::BTreeMap<String, String> {
    let mut session_env = std::collections::BTreeMap::new();
    session_env.insert(
        "PI_CODING_AGENT_DIR".to_owned(),
        config.agent_dir().display().to_string(),
    );
    session_env.extend(env);
    session_env.extend(
        secret_ops::git_env(&config.ws_root)
            .into_iter()
            .map(|(k, v)| (k.to_owned(), v)),
    );
    session_env
}

/// The answer to a request about SSH keys. A runner without `ssh-agent` answers `unavailable`.
fn ssh_result(
    id: RequestId,
    result: Result<(), crate::ssh::SshError>,
) -> Result<RunnerToServer, OpError> {
    match result {
        Ok(()) => Ok(RunnerToServer::Ack { id }),
        Err(crate::ssh::SshError::Unavailable(m)) => Err(OpError::new("unavailable", m)),
        Err(crate::ssh::SshError::Failed(m)) => Err(OpError::new("ssh_failed", m)),
    }
}

/// True when pi refused a command because it does not know the model ("Model not found").
fn model_not_found(response: &Value) -> bool {
    response.get("success").and_then(Value::as_bool) == Some(false)
        && response
            .get("error")
            .and_then(Value::as_str)
            .is_some_and(|e| e.contains("Model not found"))
}

#[cfg(test)]
mod env_tests {
    use super::*;

    #[test]
    fn session_env_has_the_git_helper_and_no_secret() {
        let config = super::super::DaemonConfig::new("tok", "/ws");
        let mut given = std::collections::BTreeMap::new();
        given.insert("GIT_CONFIG_COUNT".to_owned(), "9".to_owned());
        given.insert("KEEP".to_owned(), "1".to_owned());
        let env = build_session_env(&config, given);
        assert_eq!(env["GIT_CONFIG_COUNT"], "1", "the runner value wins");
        assert_eq!(env["KEEP"], "1");
        assert_eq!(env["GIT_CONFIG_KEY_0"], "credential.helper");
        assert_eq!(
            env["GIT_CONFIG_VALUE_0"],
            "store --file='/ws/.config/git-credentials'"
        );
        assert!(!env.values().any(|v| v.contains("tok") && v != "1"));
    }
}
