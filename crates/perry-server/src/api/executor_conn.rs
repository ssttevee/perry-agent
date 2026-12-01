//! `GET /executor/connect`: the WebSocket of an executor (WI-088, design-v6 section 4.3).
//!
//! The path needs no user session. The signature of the executor is the credential:
//!
//! 1. The server sends `challenge {nonce}`.
//! 2. The executor sends `hello` within [`HELLO_TIMEOUT`]. The server checks the protocol
//!    version, the executor (known, not revoked) and the ed25519 signature of
//!    `signing_payload(nonce, executor_id)`. Each failure closes the socket with the same close
//!    reason `authentication failed`, so a caller cannot tell which executors exist. A wrong
//!    protocol version has its own reason.
//! 3. The server answers `hello_ack` and the connection is online.
//!
//! The server pings every [`PING_INTERVAL_SECS`] seconds. It closes the connection after
//! [`OFFLINE_AFTER_SECS`] seconds without any message. A second connection of the same executor
//! replaces the first. When a connection ends (and no newer one replaced it), the executor is
//! offline: its execs fail with `executor_lost` and its terminals end with `executor_lost`.

use std::net::SocketAddr;
use std::time::Duration;

use axum::Router;
use axum::extract::ws::{CloseFrame, Message, WebSocket, WebSocketUpgrade};
use axum::extract::{ConnectInfo, FromRequestParts, State};
use axum::http::request::Parts;
use axum::response::Response;
use axum::routing::get;
use base64::Engine;
use futures_util::StreamExt;
use perry_protocol::ExecutorId;
use perry_protocol::executor::{
    EXECUTOR_PROTOCOL_VERSION, ExecutorStatus, ExecutorToServer, NONCE_BYTES, OFFLINE_AFTER_SECS,
    PING_INTERVAL_SECS, ServerToExecutor, protocol_supported, signing_payload,
};
use rand::RngCore;
use tokio::sync::mpsc;
use tokio::time::Instant;

use super::executor_hub::Generation;
use super::executors::verifying_key;
use super::state::AppState;
use crate::db;

/// The time that an executor has to send `hello` after the challenge.
pub const HELLO_TIMEOUT: Duration = Duration::from_secs(10);

/// WebSocket close code for a failed handshake (policy violation).
const CLOSE_POLICY: u16 = 1008;

/// The router with only the executor connect path. The private listener serves it alone. The
/// public router merges it outside the auth layer.
pub fn router(state: AppState) -> Router {
    Router::new()
        .route("/executor/connect", get(connect))
        .with_state(state)
}

/// The address of the caller: the first `X-Forwarded-For` value, else the socket peer.
pub struct Peer(Option<String>);

impl<S: Send + Sync> FromRequestParts<S> for Peer {
    type Rejection = std::convert::Infallible;

    async fn from_request_parts(parts: &mut Parts, _: &S) -> Result<Self, Self::Rejection> {
        let forwarded = parts
            .headers
            .get("x-forwarded-for")
            .and_then(|v| v.to_str().ok())
            .and_then(|v| v.split(',').next())
            .map(|v| v.trim().to_owned())
            .filter(|v| !v.is_empty() && v.len() <= 64 && !v.chars().any(char::is_control));
        let peer = parts
            .extensions
            .get::<ConnectInfo<SocketAddr>>()
            .map(|ConnectInfo(addr)| addr.ip().to_string());
        Ok(Peer(forwarded.or(peer)))
    }
}

async fn connect(
    State(st): State<AppState>,
    Peer(address): Peer,
    ws: WebSocketUpgrade,
) -> Response {
    // A hello and a bundle chunk are small. Allow 2 MiB for the largest message.
    ws.max_message_size(2 * 1024 * 1024)
        .on_upgrade(move |socket| run(st, socket, address))
}

async fn close(socket: &mut WebSocket, code: u16, reason: &'static str) {
    let _ = socket
        .send(Message::Close(Some(CloseFrame {
            code,
            reason: reason.into(),
        })))
        .await;
}

/// Why a handshake failed.
enum Refused {
    Auth,
    Protocol,
}

/// The handshake. Returns the row and the data of `hello`.
async fn handshake(
    st: &AppState,
    socket: &mut WebSocket,
    nonce: &[u8],
) -> Result<
    (
        db::Executor,
        ExecutorId,
        String,
        perry_protocol::executor::ExecutorCapabilities,
    ),
    Refused,
> {
    let hello = tokio::time::timeout(HELLO_TIMEOUT, async {
        while let Some(Ok(msg)) = socket.next().await {
            if let Message::Text(text) = msg {
                return serde_json::from_str::<ExecutorToServer>(&text).ok();
            }
            if matches!(msg, Message::Close(_)) {
                return None;
            }
        }
        None
    })
    .await
    .ok()
    .flatten();
    let Some(ExecutorToServer::Hello {
        executor_id,
        signature,
        protocol,
        version,
        capabilities,
    }) = hello
    else {
        return Err(Refused::Auth);
    };
    let row = st
        .db
        .get_executor(&executor_id.to_string())
        .await
        .ok()
        .flatten()
        .filter(|row| row.revoked_at.is_none())
        .ok_or(Refused::Auth)?;
    let key = verifying_key(&row).ok_or(Refused::Auth)?;
    let signature: [u8; 64] = base64::engine::general_purpose::STANDARD
        .decode(signature)
        .ok()
        .and_then(|bytes| bytes.try_into().ok())
        .ok_or(Refused::Auth)?;
    let payload = signing_payload(nonce, &executor_id);
    key.verify_strict(&payload, &ed25519_dalek::Signature::from_bytes(&signature))
        .map_err(|_| Refused::Auth)?;
    if !protocol_supported(protocol) {
        return Err(Refused::Protocol);
    }
    Ok((row, executor_id, version, capabilities))
}

async fn run(st: AppState, mut socket: WebSocket, address: Option<String>) {
    let mut nonce = [0u8; NONCE_BYTES];
    rand::rngs::OsRng.fill_bytes(&mut nonce);
    let challenge = ServerToExecutor::Challenge {
        nonce: base64::engine::general_purpose::STANDARD.encode(nonce),
    };
    let Ok(text) = serde_json::to_string(&challenge) else {
        return;
    };
    if socket.send(Message::Text(text.into())).await.is_err() {
        return;
    }
    let (row, id, version, capabilities) = match handshake(&st, &mut socket, &nonce).await {
        Ok(ok) => ok,
        Err(Refused::Auth) => {
            return close(&mut socket, CLOSE_POLICY, "authentication failed").await;
        }
        Err(Refused::Protocol) => {
            return close(&mut socket, CLOSE_POLICY, "unsupported protocol version").await;
        }
    };
    let caps_json = serde_json::to_string(&capabilities).unwrap_or_else(|_| "{}".to_owned());
    if let Err(err) = st
        .db
        .record_executor_connect(&row.id, &caps_json, address.as_deref(), &version)
        .await
    {
        tracing::error!(%err, executor = %row.id, "cannot store an executor connect");
        return close(&mut socket, 1011, "internal error").await;
    }
    // The ack is the first message of the connection. Queue it before the hub can send more.
    let (tx, mut rx) = mpsc::unbounded_channel::<ServerToExecutor>();
    let _ = tx.send(ServerToExecutor::HelloAck {
        executor_id: id,
        name: row.name.clone(),
        protocol: Some(EXECUTOR_PROTOCOL_VERSION),
    });
    let connected = st.executors.connect(id, tx);
    let generation = connected.generation;
    // A revoke between the check of the handshake and `connect` found no connection to close.
    // The revoke writes the row first, so this read sees it (or the revoke sees the connection).
    let revoked = match st.db.get_executor(&row.id).await {
        Ok(Some(fresh)) => fresh.revoked_at.is_some(),
        Ok(None) => true,
        Err(_) => false,
    };
    if revoked {
        st.executors.disconnect(id, generation);
        return close(&mut socket, CLOSE_POLICY, "authentication failed").await;
    }
    if connected.replaced {
        // The old connection fails its execs in the hub. Its terminals end here.
        st.terminals.executor_gone(&st.hub, id);
    }
    tracing::info!(executor = %id, name = %row.name, "executor connected");
    if let Ok(Some(fresh)) = st.db.get_executor(&row.id).await {
        st.publish_executor_status(&fresh, ExecutorStatus::Online)
            .await;
    }
    {
        let st = st.clone();
        tokio::spawn(async move { st.send_due_checkout_removals(id, generation).await });
    }

    let mut ping = tokio::time::interval(Duration::from_secs(PING_INTERVAL_SECS));
    ping.tick().await; // The first tick is at once.
    let idle = Duration::from_secs(OFFLINE_AFTER_SECS);
    let mut last_message = Instant::now();
    loop {
        let deadline = last_message + idle;
        tokio::select! {
            incoming = socket.next() => {
                let Some(Ok(msg)) = incoming else { break };
                last_message = Instant::now();
                match msg {
                    Message::Text(text) => match serde_json::from_str::<ExecutorToServer>(&text) {
                        Ok(msg) => on_message(&st, id, generation, msg).await,
                        Err(err) => tracing::warn!(executor = %id, %err, "an executor sent a message that is not valid"),
                    },
                    Message::Close(_) => break,
                    _ => {}
                }
            }
            outgoing = rx.recv() => {
                let Some(msg) = outgoing else { break };
                let Ok(text) = serde_json::to_string(&msg) else { continue };
                if socket.send(Message::Text(text.into())).await.is_err() {
                    break;
                }
            }
            _ = ping.tick() => {
                let request = st.executors.next_request_id();
                let _ = st.executors.send(id, ServerToExecutor::Ping { id: request });
            }
            () = tokio::time::sleep_until(deadline) => {
                tracing::warn!(executor = %id, "an executor sent nothing for {OFFLINE_AFTER_SECS} s");
                break;
            }
            () = connected.close.notified() => {
                close(&mut socket, 1000, "closed by the server").await;
                break;
            }
        }
    }
    drop(rx);
    let was_current = st.executors.disconnect(id, generation);
    if was_current {
        st.terminals.executor_gone(&st.hub, id);
        tracing::info!(executor = %id, "executor disconnected");
        if let Ok(Some(fresh)) = st.db.get_executor(&row.id).await {
            st.publish_executor_status(&fresh, ExecutorStatus::Offline)
                .await;
        }
    }
}

async fn on_message(st: &AppState, id: ExecutorId, generation: Generation, msg: ExecutorToServer) {
    match msg {
        ExecutorToServer::Hello { .. } => {}
        ExecutorToServer::ExecOutput { .. }
        | ExecutorToServer::ExecExit { .. }
        | ExecutorToServer::ResultChunk { .. } => st.executors.from_executor(id, generation, msg),
        ExecutorToServer::Pong { id: request } => {
            // Any message is a sign of life. Keep `last_seen_at` of the row.
            if let Err(err) = st.db.touch_executor(&id.to_string()).await {
                tracing::debug!(%err, "cannot touch an executor");
            }
            let _ = st
                .executors
                .reply(id, request, ExecutorToServer::Pong { id: request });
        }
        ExecutorToServer::Ack { id: request } => {
            let _ = st
                .executors
                .reply(id, request, ExecutorToServer::Ack { id: request });
        }
        ExecutorToServer::TerminalReplay { id: request, .. }
        | ExecutorToServer::TerminalListResult { id: request, .. } => {
            let _ = st.executors.reply(id, request, msg);
        }
        ExecutorToServer::Error {
            id: Some(request), ..
        } => {
            // An error answers a request, or it refuses an exec.
            if !st.executors.reply(id, request, msg.clone()) {
                st.executors.from_executor(id, generation, msg);
            }
        }
        ExecutorToServer::Error {
            id: None,
            code,
            message,
        } => {
            tracing::warn!(executor = %id, code, message, "an executor reported an error");
        }
        ExecutorToServer::TerminalOutput {
            terminal_id,
            offset,
            data,
        } => st.executor_terminal_output(id, terminal_id, offset, &data),
        ExecutorToServer::TerminalResized {
            terminal_id,
            offset,
            cols,
            rows,
        } => st.executor_terminal_resized(id, terminal_id, offset, cols, rows),
        ExecutorToServer::TerminalExited {
            terminal_id,
            code,
            reason,
        } => st.executor_terminal_exited(id, terminal_id, code, reason),
    }
}
