//! `GET /api/v1/ws`: the client WebSocket (design section 14).
//!
//! The handler needs an authenticated user. Each connection has a writer task that sends the
//! queued messages. The reader loop handles the client messages. A `resync` runs in its own
//! task, so a slow runner does not block `ping`.

use axum::extract::State;
use axum::extract::ws::{Message, WebSocket, WebSocketUpgrade};
use axum::response::Response;
use futures_util::{SinkExt, StreamExt};
use perry_protocol::client_ws::{ClientMsg, ServerMsg};
use perry_protocol::{SessionId, Topic, WorkspaceId};
use std::sync::atomic::Ordering;

use super::error::{ApiErr, ApiResult};
use super::extract::Auth;
use super::hub::ConnId;
use super::mapping;
use super::runner::RunnerError;
use super::state::AppState;
use crate::db::Action;
use crate::identity::AuthenticatedUser;
use perry_protocol::client_ws::ResyncStatus;

/// The largest client message.
const MAX_MESSAGE: usize = 1 << 20;

pub async fn handler(
    State(st): State<AppState>,
    Auth(user): Auth,
    upgrade: WebSocketUpgrade,
) -> Response {
    // A browser client sends `perry.v1` and `perry.bearer.<token>`. The server selects only
    // `perry.v1`, so it never sends the token back.
    upgrade
        .protocols([crate::auth::WS_PROTOCOL])
        .max_message_size(MAX_MESSAGE)
        .on_upgrade(move |socket| run(st, user, socket))
}

async fn run(st: AppState, user: AuthenticatedUser, socket: WebSocket) {
    let (mut sink, mut stream) = socket.split();
    let super::hub::ConnHandle { id, mut rx, queued } = st.hub.register(user.user_id.clone());
    let mut writer = tokio::spawn(async move {
        while let Some(msg) = rx.recv().await {
            queued.fetch_sub(1, Ordering::AcqRel);
            let Ok(text) = serde_json::to_string(&msg) else {
                continue;
            };
            if sink.send(Message::Text(text.into())).await.is_err() {
                return;
            }
        }
        // The hub removed the connection (a slow client). Close the socket.
        let _ = sink.close().await;
    });

    let reader = async {
        while let Some(Ok(frame)) = stream.next().await {
            match frame {
                Message::Text(text) => match serde_json::from_str::<ClientMsg>(&text) {
                    Ok(msg) => handle(&st, &user, id, msg).await,
                    Err(err) => st.hub.send_to(
                        id,
                        ServerMsg::Error {
                            code: "invalid_request".to_owned(),
                            message: format!("bad message: {err}"),
                        },
                    ),
                },
                Message::Binary(_) => st.hub.send_to(
                    id,
                    ServerMsg::Error {
                        code: "invalid_request".to_owned(),
                        message: "binary frames are not supported".to_owned(),
                    },
                ),
                Message::Close(_) => break,
                Message::Ping(_) | Message::Pong(_) => {}
            }
        }
    };
    tokio::select! {
        () = reader => {}
        _ = &mut writer => {}
    }
    st.hub.unregister(id);
    super::terminals::disconnect(&st, id);
    writer.abort();
}

fn error_msg(err: &ApiErr) -> ServerMsg {
    ServerMsg::Error {
        code: err.code.to_owned(),
        message: err.message.clone(),
    }
}

/// Check that the user can see the topic. Returns the workspace of the topic.
async fn authorize_topic(
    st: &AppState,
    user: &AuthenticatedUser,
    topic: &Topic,
) -> ApiResult<WorkspaceId> {
    match topic {
        Topic::Workspace(ws) => {
            st.authorize(user, &ws.to_string(), Action::View).await?;
            Ok(*ws)
        }
        Topic::Terminal(id) => Ok(super::terminals::authorize_view(st, user, *id).await?.1),
        Topic::Session(sid) => {
            let (row, _) = st
                .session_access(user, &sid.to_string(), Action::View, false)
                .await?;
            mapping::id(&row.workspace_id)
        }
    }
}

async fn handle(st: &AppState, user: &AuthenticatedUser, conn: ConnId, msg: ClientMsg) {
    match msg {
        ClientMsg::Ping => st.hub.send_to(conn, ServerMsg::Pong),
        ClientMsg::Subscribe { topics } => {
            for topic in topics {
                if let Topic::Terminal(id) = topic {
                    super::terminals::watch(st, user, conn, id).await;
                    continue;
                }
                match authorize_topic(st, user, &topic).await {
                    // The hub queues the open UI requests of a session with the subscription.
                    Ok(ws) => st.hub.subscribe_with_pending(conn, topic, ws),
                    Err(err) => st.hub.send_to(conn, error_msg(&err)),
                }
            }
        }
        ClientMsg::Unsubscribe { topics } => {
            for topic in &topics {
                if let Topic::Terminal(id) = topic {
                    super::terminals::unwatch(st, conn, *id);
                    continue;
                }
                st.hub.unsubscribe(conn, topic);
            }
        }
        ClientMsg::Resync {
            session_id,
            last_seq,
            epoch,
        } => resync(st, user, conn, session_id, last_seq, epoch).await,
        ClientMsg::TerminalInput { terminal_id, data } => {
            super::terminals::input(st, user, conn, terminal_id, &data).await;
        }
        ClientMsg::TerminalResize {
            terminal_id,
            cols,
            rows,
        } => super::terminals::resize(st, user, conn, terminal_id, cols, rows).await,
        ClientMsg::TerminalHidden { terminal_id } => {
            super::terminals::hidden(st, conn, terminal_id);
        }
    }
}

async fn resync(
    st: &AppState,
    user: &AuthenticatedUser,
    conn: ConnId,
    session: SessionId,
    last_seq: u64,
    epoch: Option<String>,
) {
    let ws = match authorize_topic(st, user, &Topic::Session(session)).await {
        Ok(ws) => ws,
        Err(err) => {
            st.hub.send_to(conn, error_msg(&err));
            return;
        }
    };
    // From now, live messages of this session wait until the replay is sent.
    if !st.hub.begin_resync(conn, session, ws) {
        st.hub.send_to(
            conn,
            ServerMsg::Error {
                code: "resync_in_progress".to_owned(),
                message: "a resync of this session is already running".to_owned(),
            },
        );
        return;
    }
    let st = st.clone();
    tokio::spawn(async move {
        match st.runner.resync(ws, session, last_seq, epoch).await {
            Ok(outcome) => {
                let replay = outcome
                    .events
                    .into_iter()
                    .map(|e| ServerMsg::SessionEvent {
                        session_id: session,
                        epoch: outcome.epoch.clone(),
                        seq: e.seq,
                        event: e.event,
                    })
                    .collect();
                let result = ServerMsg::ResyncResult {
                    session_id: session,
                    status: outcome.status,
                    last_seq: outcome.last_seq,
                    epoch: outcome.epoch.clone(),
                };
                st.hub.finish_resync(
                    conn,
                    session,
                    replay,
                    result,
                    outcome.epoch.as_deref(),
                    outcome.last_seq,
                );
            }
            Err(RunnerError::Rejected { code, .. }) if code == "unknown_session" => {
                // The runner has no such session (it restarted). Answer with a gap, so that
                // the client loads the entries again. A plain error would leave its resync
                // pending.
                let result = ServerMsg::ResyncResult {
                    session_id: session,
                    status: ResyncStatus::Gap,
                    last_seq: 0,
                    epoch: None,
                };
                st.hub
                    .finish_resync(conn, session, Vec::new(), result, None, 0);
            }
            Err(err) => {
                let err = ApiErr::from(err);
                st.hub
                    .finish_resync(conn, session, Vec::new(), error_msg(&err), None, 0);
            }
        }
    });
}
