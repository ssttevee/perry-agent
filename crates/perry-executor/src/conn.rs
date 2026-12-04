//! The WebSocket connection: the handshake, the message loop and the dispatch.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use ed25519_dalek::Signer as _;
use futures_util::{Sink, SinkExt, Stream, StreamExt};
use perry_protocol::executor::{
    EXECUTOR_PROTOCOL_MIN, EXECUTOR_PROTOCOL_VERSION, ExecutorCapabilities, ExecutorToServer,
    OFFLINE_AFTER_SECS, ServerToExecutor, protocol_supported, signing_payload,
};
use perry_protocol::terminal::MAX_INPUT_BYTES;
use perry_protocol::{RequestId, SessionId, WorkspaceId};
use tokio::sync::{mpsc, watch};
use tokio::task::JoinSet;
use tokio_tungstenite::tungstenite::{Error as WsError, Message};

use crate::error::{Error, Result, format_error_chain};
use crate::job::{BundleChunk, JobCtx, StartReq, run_job};
use crate::runtime::Runtime;
use crate::terminal::Terminals;

/// The executor expects a message from the server at least this often (the server pings every
/// 20 seconds). After this time without a frame, the executor drops the connection.
const IDLE_LIMIT: Duration = Duration::from_secs(OFFLINE_AFTER_SECS + 30);

/// The sender of messages to the server. It can be cloned and used from any thread.
#[derive(Clone, Debug)]
pub struct Tx(mpsc::UnboundedSender<Message>);

impl Tx {
    pub fn channel() -> (Self, mpsc::UnboundedReceiver<Message>) {
        let (tx, rx) = mpsc::unbounded_channel();
        (Self(tx), rx)
    }

    /// Send a message. It is dropped when the connection is gone.
    pub fn send(&self, msg: ExecutorToServer) {
        match serde_json::to_string(&msg) {
            Ok(text) => {
                let _ = self.0.send(Message::text(text));
            }
            Err(e) => tracing::error!("cannot encode a message: {e}"),
        }
    }

    fn raw(&self, msg: Message) {
        let _ = self.0.send(msg);
    }

    fn error(&self, id: Option<RequestId>, code: &str, message: impl Into<String>) {
        self.send(ExecutorToServer::Error {
            id,
            code: code.to_owned(),
            message: message.into(),
        });
    }
}

fn text_of(msg: Message) -> Option<Result<String>> {
    match msg {
        Message::Text(t) => Some(Ok(t.as_str().to_owned())),
        Message::Close(frame) => Some(Err(Error::Connection(match frame {
            Some(f) => format!("the server closed the connection: {} {}", f.code, f.reason),
            None => "the server closed the connection".into(),
        }))),
        _ => None,
    }
}

async fn next_text<S>(ws: &mut S) -> Result<String>
where
    S: Stream<Item = std::result::Result<Message, WsError>> + Unpin,
{
    loop {
        let item = tokio::time::timeout(Duration::from_secs(30), ws.next())
            .await
            .map_err(|_| Error::Connection("timeout in the handshake".into()))?;
        match item {
            None => return Err(Error::Connection("the connection closed".into())),
            Some(Err(e)) => return Err(Error::Connection(format_error_chain(&e))),
            Some(Ok(msg)) => {
                if let Some(text) = text_of(msg) {
                    return text;
                }
            }
        }
    }
}

/// The handshake: answer the challenge and wait for `hello_ack`.
pub async fn handshake<S>(
    rt: &Runtime,
    ws: &mut S,
    capabilities: ExecutorCapabilities,
) -> Result<()>
where
    S: Stream<Item = std::result::Result<Message, WsError>>
        + Sink<Message, Error = WsError>
        + Unpin,
{
    let first = next_text(ws).await?;
    let ServerToExecutor::Challenge { nonce } = parse(&first)? else {
        return Err(Error::Connection("expected a challenge".into()));
    };
    let nonce = STANDARD
        .decode(nonce)
        .map_err(|e| Error::Connection(format!("bad nonce: {e}")))?;
    let executor_id = rt.config.executor_id;
    let signature = rt.key.sign(&signing_payload(&nonce, &executor_id));
    let hello = ExecutorToServer::Hello {
        executor_id,
        signature: STANDARD.encode(signature.to_bytes()),
        protocol: EXECUTOR_PROTOCOL_VERSION,
        version: crate::VERSION.to_owned(),
        capabilities,
    };
    let text = serde_json::to_string(&hello).map_err(|e| Error::Connection(e.to_string()))?;
    ws.send(Message::text(text))
        .await
        .map_err(|e| Error::Connection(format_error_chain(&e)))?;
    match parse(&next_text(ws).await?)? {
        ServerToExecutor::HelloAck { name, protocol, .. } => {
            let server = check_server_protocol(protocol)?;
            tracing::info!("connected to the server as {name} (protocol {server})");
            Ok(())
        }
        other => Err(Error::Connection(format!(
            "expected hello_ack, got {other:?}"
        ))),
    }
}

/// Check the protocol version of the server. An old server does not send it: it speaks
/// version 1.
pub fn check_server_protocol(protocol: Option<u32>) -> Result<u32> {
    let server = protocol.unwrap_or(1);
    if protocol_supported(server) {
        Ok(server)
    } else {
        Err(Error::Connection(format!(
            "the server speaks executor protocol {server}, but this executor accepts \
             {EXECUTOR_PROTOCOL_MIN} to {EXECUTOR_PROTOCOL_VERSION}. Upgrade the executor."
        )))
    }
}

fn parse(text: &str) -> Result<ServerToExecutor> {
    serde_json::from_str(text).map_err(|e| Error::Connection(format!("bad message: {e}")))
}

struct ExecHandle {
    cancel: watch::Sender<bool>,
    chunks: mpsc::UnboundedSender<BundleChunk>,
    workspace_id: WorkspaceId,
    session_id: SessionId,
}

type ExecMap = Arc<Mutex<HashMap<RequestId, ExecHandle>>>;

struct Connection {
    rt: Arc<Runtime>,
    tx: Tx,
    execs: ExecMap,
    tasks: JoinSet<()>,
    terminals: Arc<Terminals>,
}

/// Run the message loop of a connection after the handshake. It returns when the connection
/// ends. It stops all execs and kills all terminals first.
pub async fn serve<S>(rt: Arc<Runtime>, ws: S) -> Result<()>
where
    S: Stream<Item = std::result::Result<Message, WsError>>
        + Sink<Message, Error = WsError>
        + Unpin
        + Send
        + 'static,
{
    let (mut sink, mut stream) = ws.split();
    let (tx, mut rx) = Tx::channel();
    let mut writer = tokio::spawn(async move {
        while let Some(msg) = rx.recv().await {
            if sink.send(msg).await.is_err() {
                return;
            }
        }
        let _ = sink.close().await;
    });
    let mut conn = Connection {
        rt,
        tx: tx.clone(),
        execs: ExecMap::default(),
        tasks: JoinSet::new(),
        terminals: Arc::new(Terminals::new()),
    };

    let result = loop {
        tokio::select! {
            _ = &mut writer => break Err(Error::Connection("cannot write to the server".into())),
            item = tokio::time::timeout(IDLE_LIMIT, stream.next()) => match item {
                Err(_) => break Err(Error::Connection("no message from the server".into())),
                Ok(None) => break Ok(()),
                Ok(Some(Err(e))) => break Err(Error::Connection(format_error_chain(&e))),
                Ok(Some(Ok(Message::Ping(p)))) => tx.raw(Message::Pong(p)),
                Ok(Some(Ok(Message::Close(_)))) => break Ok(()),
                Ok(Some(Ok(Message::Text(text)))) => match serde_json::from_str(text.as_str()) {
                    Ok(msg) => conn.handle(msg),
                    Err(e) => tracing::warn!("bad message from the server: {e}"),
                },
                Ok(Some(Ok(_))) => {}
            },
        }
    };

    // The connection is gone: kill terminals, stop execs, and wait for their end.
    conn.shutdown().await;
    drop(conn);
    drop(tx);
    if tokio::time::timeout(Duration::from_secs(2), &mut writer)
        .await
        .is_err()
    {
        writer.abort();
    }
    result
}

impl Connection {
    fn handle(&mut self, msg: ServerToExecutor) {
        match msg {
            ServerToExecutor::Challenge { .. } | ServerToExecutor::HelloAck { .. } => {}
            ServerToExecutor::Ping { id } => self.tx.send(ExecutorToServer::Pong { id }),
            ServerToExecutor::ExecStart {
                id,
                workspace_id,
                session_id,
                bundle_chunks,
                snapshot,
                forced_files,
                command,
                timeout_s,
                sync_back,
                env,
            } => self.exec_start(StartReq {
                id,
                workspace_id,
                session_id,
                bundle_chunks,
                snapshot,
                forced_files,
                command,
                timeout_s,
                sync_back,
                env,
            }),
            ServerToExecutor::BundleChunk { id, index, data } => {
                let Ok(bytes) = STANDARD.decode(data) else {
                    tracing::warn!("exec {id}: bad base64 in a bundle chunk");
                    if let Some(h) = self.execs.lock().expect("exec map").get(&id) {
                        let _ = h.cancel.send(true);
                    }
                    return;
                };
                if let Some(h) = self.execs.lock().expect("exec map").get(&id) {
                    let _ = h.chunks.send((index, bytes));
                }
            }
            ServerToExecutor::ExecCancel { id } => {
                if let Some(h) = self.execs.lock().expect("exec map").get(&id) {
                    let _ = h.cancel.send(true);
                }
            }
            ServerToExecutor::CheckoutRemove {
                id,
                workspace_id,
                session_id,
            } => self.checkout_remove(id, workspace_id, session_id),
            ServerToExecutor::TerminalOpen {
                id,
                terminal_id,
                workspace_id,
                session_id,
                cols,
                rows,
                env,
                ..
            } => {
                let checkouts = &self.rt.checkouts;
                if !checkouts.exists(workspace_id, session_id) {
                    self.tx
                        .error(Some(id), "no_checkout", "the session has no checkout here");
                    return;
                }
                checkouts.touch(workspace_id, session_id);
                let path = checkouts.path(workspace_id, session_id);
                match self.terminals.open(
                    self.tx.clone(),
                    &self.rt.shell,
                    &path,
                    terminal_id,
                    workspace_id,
                    session_id,
                    cols,
                    rows,
                    &crate::exec::ChildEnv::new(
                        &env,
                        &self
                            .rt
                            .config
                            .root
                            .join("cache")
                            .join(workspace_id.to_string()),
                    ),
                ) {
                    Ok(()) => self.tx.send(ExecutorToServer::Ack { id }),
                    Err(e) => self.tx.error(Some(id), e.code, e.message),
                }
            }
            ServerToExecutor::TerminalList { id } => {
                self.tx.send(ExecutorToServer::TerminalListResult {
                    id,
                    terminals: Vec::new(),
                });
            }
            ServerToExecutor::TerminalInput { terminal_id, data } => {
                if data.len() <= MAX_INPUT_BYTES * 2
                    && let Ok(bytes) = STANDARD.decode(data)
                {
                    self.terminals.input(terminal_id, bytes);
                }
            }
            ServerToExecutor::TerminalResize {
                terminal_id,
                cols,
                rows,
            } => self.terminals.resize(terminal_id, cols, rows),
            ServerToExecutor::TerminalClose { id, terminal_id } => {
                self.terminals.close(terminal_id);
                self.tx.send(ExecutorToServer::Ack { id });
            }
            ServerToExecutor::TerminalSubscribe { id, terminal_id } => {
                if let Err(e) = self.terminals.subscribe(id, terminal_id) {
                    self.tx.error(Some(id), e.code, e.message);
                }
            }
            ServerToExecutor::TerminalUnsubscribe { id, terminal_id } => {
                self.terminals.unsubscribe(terminal_id);
                self.tx.send(ExecutorToServer::Ack { id });
            }
        }
    }

    fn exec_start(&mut self, req: StartReq) {
        let id = req.id;
        // An upgrade waits for the running execs, and it admits no new one.
        let Some(permit) = self.rt.gate.enter() else {
            self.tx.error(
                Some(id),
                "executor_upgrading",
                "the executor waits to upgrade itself; try again in a moment",
            );
            return;
        };
        let (cancel_tx, cancel_rx) = watch::channel(false);
        let (chunk_tx, chunk_rx) = mpsc::unbounded_channel();
        {
            let mut execs = self.execs.lock().expect("exec map");
            if execs.contains_key(&id) {
                self.tx
                    .error(Some(id), "duplicate_exec", "the exec id is in use");
                return;
            }
            execs.insert(
                id,
                ExecHandle {
                    cancel: cancel_tx,
                    chunks: chunk_tx,
                    workspace_id: req.workspace_id,
                    session_id: req.session_id,
                },
            );
        }
        let ctx = JobCtx {
            tx: self.tx.clone(),
            checkouts: Arc::clone(&self.rt.checkouts),
            shell: self.rt.shell.clone(),
            tmp_dir: self.rt.tmp_dir(),
            cache_root: self.rt.config.cache_root(),
        };
        let turn = self.rt.checkouts.enqueue(req.workspace_id, req.session_id);
        let execs = Arc::clone(&self.execs);
        self.tasks.spawn(async move {
            run_job(ctx, req, turn, chunk_rx, cancel_rx).await;
            execs.lock().expect("exec map").remove(&id);
            drop(permit);
        });
    }

    fn checkout_remove(&mut self, id: RequestId, ws: WorkspaceId, session: SessionId) {
        self.terminals.close_session(ws, session);
        for h in self.execs.lock().expect("exec map").values() {
            if h.workspace_id == ws && h.session_id == session {
                let _ = h.cancel.send(true);
            }
        }
        let tx = self.tx.clone();
        let checkouts = Arc::clone(&self.rt.checkouts);
        let turn = checkouts.enqueue(ws, session);
        self.tasks.spawn(async move {
            let _guard = turn.wait().await;
            match checkouts.remove(ws, session) {
                Ok(()) => tx.send(ExecutorToServer::Ack { id }),
                Err(e) => tx.error(Some(id), "remove_failed", e.to_string()),
            }
        });
    }

    async fn shutdown(&mut self) {
        self.terminals.kill_all();
        for h in self.execs.lock().expect("exec map").values() {
            let _ = h.cancel.send(true);
        }
        while self.tasks.join_next().await.is_some() {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_server_protocol_must_be_in_the_range() {
        assert_eq!(check_server_protocol(None).unwrap(), 1);
        assert_eq!(
            check_server_protocol(Some(EXECUTOR_PROTOCOL_MIN)).unwrap(),
            EXECUTOR_PROTOCOL_MIN
        );
        assert_eq!(
            check_server_protocol(Some(EXECUTOR_PROTOCOL_VERSION)).unwrap(),
            EXECUTOR_PROTOCOL_VERSION
        );
        assert!(check_server_protocol(Some(EXECUTOR_PROTOCOL_VERSION + 1)).is_err());
        assert!(check_server_protocol(Some(EXECUTOR_PROTOCOL_MIN - 1)).is_err());
    }
}
