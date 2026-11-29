//! The event forwarder: one task per session and connection.
//!
//! It sends live events and `session_state` messages to the server. It also
//! runs `resync`: replay, `resync_result`, then live events.
//!
//! Ordering rule: a resync takes the replay and a new live receiver in one
//! step (`subscribe_since`). The forwarder drops the old receiver. So an event
//! is in the replay or in the new receiver, never in both and never in none.
//! `last_sent` also drops any event that the connection already sent.

use std::sync::Arc;

use perry_protocol::client_ws::ResyncStatus;
use perry_protocol::runner::RunnerToServer;
use perry_protocol::{RequestId, SessionId, SessionStatus};
use serde_json::Value;
use tokio::sync::{broadcast, mpsc};

use super::State;
use crate::buffer::SeqEvent;
use crate::error::Error;
use crate::supervisor::{SESSION_RELOADED_EVENT, SESSION_STOPPED_EVENT};

/// A control message for a forwarder.
#[derive(Debug)]
pub enum Ctrl {
    /// Run a resync.
    Resync {
        id: RequestId,
        since_seq: u64,
        /// The epoch that the caller knows. `None` means unknown: the runner trusts `since_seq`.
        epoch: Option<String>,
    },
    /// Compute the session state again (for example after a UI answer).
    Refresh,
}

/// How a forwarder starts.
#[derive(Debug, Clone, Copy)]
pub enum Start {
    /// A new session. Send all buffered events as live events.
    FromBeginning,
    /// An existing session on a new connection. Send live events only.
    /// Send the pending dialog requests. The server resyncs the events itself.
    Attach,
}

const DIALOG_METHODS: [&str; 4] = ["select", "confirm", "input", "editor"];

fn is_dialog_request(event: &Value) -> bool {
    event.get("type").and_then(Value::as_str) == Some("extension_ui_request")
        && event
            .get("method")
            .and_then(Value::as_str)
            .is_some_and(|m| DIALOG_METHODS.contains(&m))
}

struct Forwarder {
    state: Arc<State>,
    out: mpsc::Sender<RunnerToServer>,
    session_id: SessionId,
    key: String,
    /// The epoch of the session entry that this forwarder follows.
    epoch: Option<String>,
    last_sent: u64,
    last_state: Option<(SessionStatus, bool)>,
    /// The agent runs a prompt. Derived from the events, in order.
    busy: bool,
    /// A process is alive. Derived from the events, in order.
    alive: bool,
    /// The last process stop was a crash or an unexpected exit.
    exited: bool,
}

/// Spawn a forwarder. The task ends when `ctrl` closes, when the connection
/// closes or when the session is removed.
pub fn spawn(
    state: Arc<State>,
    out: mpsc::Sender<RunnerToServer>,
    session_id: SessionId,
    start: Start,
) -> mpsc::UnboundedSender<Ctrl> {
    let (ctrl_tx, ctrl_rx) = mpsc::unbounded_channel();
    let mut f = Forwarder {
        state,
        out,
        key: session_id.to_string(),
        session_id,
        epoch: None,
        last_sent: 0,
        last_state: None,
        busy: false,
        alive: true,
        exited: false,
    };
    // Subscribe before the task starts, so that no event is missed.
    let sup = &f.state.supervisor;
    f.epoch = sup.epoch(&f.key).ok();
    let subscribed = match start {
        Start::FromBeginning => sup
            .subscribe_since(&f.key, 0)
            .or_else(|_| sup.subscribe(&f.key).map(|rx| (Vec::new(), rx))),
        Start::Attach => sup.subscribe(&f.key).map(|rx| (Vec::new(), rx)),
    };
    let Ok((replay, rx)) = subscribed else {
        return ctrl_tx;
    };
    tokio::spawn(async move {
        f.run(replay, rx, ctrl_rx, matches!(start, Start::Attach))
            .await;
    });
    ctrl_tx
}

impl Forwarder {
    async fn send(&self, msg: RunnerToServer) -> bool {
        self.out.send(msg).await.is_ok()
    }

    async fn run(
        &mut self,
        replay: Vec<SeqEvent>,
        mut rx: broadcast::Receiver<SeqEvent>,
        mut ctrl: mpsc::UnboundedReceiver<Ctrl>,
        resend_pending: bool,
    ) {
        // Start from the supervisor state. Later, the events update it in order.
        if let Ok(s) = self.state.supervisor.status(&self.key).await {
            self.busy = s.busy;
            self.alive = s.running;
            self.exited = s.crashed;
        }
        for e in replay {
            if !self.live_event(e).await {
                return;
            }
        }
        if !self.refresh_state(None).await {
            return;
        }
        if resend_pending {
            let pending = self
                .state
                .supervisor
                .pending_ui_requests(&self.key)
                .unwrap_or_default();
            for request in pending {
                let msg = RunnerToServer::UiRequest {
                    session_id: self.session_id,
                    request,
                };
                if !self.send(msg).await {
                    return;
                }
            }
        }
        loop {
            tokio::select! {
                msg = ctrl.recv() => match msg {
                    None => return,
                    Some(Ctrl::Refresh) => {
                        if !self.refresh_state(None).await { return; }
                    }
                    Some(Ctrl::Resync { id, since_seq, epoch }) => {
                        match self.resync(id, since_seq, epoch).await {
                            Some(new_rx) => rx = new_rx,
                            None => return,
                        }
                    }
                },
                ev = rx.recv() => match ev {
                    Ok(e) => {
                        if !self.live_event(e).await { return; }
                    }
                    Err(broadcast::error::RecvError::Lagged(_)) => {
                        match self.recover().await {
                            Some(new_rx) => rx = new_rx,
                            None => return,
                        }
                    }
                    Err(broadcast::error::RecvError::Closed) => return,
                },
            }
        }
    }

    /// Send a live event, and the messages that depend on it.
    async fn live_event(&mut self, e: SeqEvent) -> bool {
        if e.seq <= self.last_sent {
            return true;
        }
        self.last_sent = e.seq;
        let kind = e
            .event
            .get("type")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_owned();
        let dialog = is_dialog_request(&e.event);
        let stopped_reason = (kind == SESSION_STOPPED_EVENT).then(|| {
            e.event
                .get("reason")
                .and_then(Value::as_str)
                .unwrap_or("exited")
                .to_owned()
        });
        let request = dialog.then(|| e.event.clone());
        let seq = e.seq;
        let msg = RunnerToServer::SessionEvent {
            session_id: self.session_id,
            epoch: self.epoch.clone(),
            seq,
            event: e.event,
            replay_of: None,
        };
        if !self.send(msg).await {
            return false;
        }
        if let Some(request) = request {
            let msg = RunnerToServer::UiRequest {
                session_id: self.session_id,
                request,
            };
            if !self.send(msg).await {
                return false;
            }
        }
        match kind.as_str() {
            SESSION_STOPPED_EVENT => {
                self.exited = stopped_reason.as_deref().unwrap_or_default() == "exited";
                self.alive = false;
                self.busy = false;
                self.refresh_state(Some(seq)).await
            }
            "agent_start" | "agent_settled" | "extension_ui_request" | SESSION_RELOADED_EVENT => {
                self.alive = true;
                self.exited = false;
                match kind.as_str() {
                    "agent_start" => self.busy = true,
                    "agent_settled" => self.busy = false,
                    _ => {}
                }
                self.refresh_state(Some(seq)).await
            }
            _ => {
                self.alive = true;
                true
            }
        }
    }

    async fn set_state(&mut self, status: SessionStatus, alive: bool, last_seq: u64) -> bool {
        if self.last_state == Some((status, alive)) {
            return true;
        }
        self.last_state = Some((status, alive));
        self.send(RunnerToServer::SessionState {
            session_id: self.session_id,
            status,
            process_alive: alive,
            last_seq,
            epoch: self.epoch.clone(),
        })
        .await
    }

    /// Read `busy`, `alive` and `exited` from the supervisor. Use it after lost events.
    async fn refresh_after_loss(&mut self) {
        if let Ok(s) = self.state.supervisor.status(&self.key).await {
            self.busy = s.busy;
            self.alive = s.running;
            self.exited = s.crashed;
        }
    }

    /// Compute the state and send `session_state` when it changed.
    ///
    /// `busy` and `alive` come from the events. Only the dialog list is read now.
    async fn refresh_state(&mut self, seq: Option<u64>) -> bool {
        let waiting = self
            .state
            .supervisor
            .pending_ui_requests(&self.key)
            .is_ok_and(|p| !p.is_empty());
        let status = if !self.alive {
            if self.exited {
                SessionStatus::Error
            } else {
                SessionStatus::Stopped
            }
        } else if waiting {
            SessionStatus::WaitingUi
        } else if self.busy {
            SessionStatus::Running
        } else {
            SessionStatus::Idle
        };
        let last_seq = seq.unwrap_or(self.last_sent);
        self.set_state(status, self.alive, last_seq).await
    }

    /// Run a resync. Return the new live receiver, or `None` when the connection is gone.
    async fn resync(
        &mut self,
        id: RequestId,
        since_seq: u64,
        epoch: Option<String>,
    ) -> Option<broadcast::Receiver<SeqEvent>> {
        let sup = &self.state.supervisor;
        // The numbers of another epoch mean nothing here. Treat that as a lost buffer.
        let foreign = matches!((&epoch, &self.epoch), (Some(a), Some(b)) if a != b);
        let subscribed = if foreign {
            Err(Error::Gap(crate::error::Gap {
                requested: since_seq,
                oldest: 0,
                last: sup.watermark(&self.key).map_or(0, |(_, s)| s),
            }))
        } else {
            sup.subscribe_since(&self.key, since_seq)
        };
        match subscribed {
            Ok((replay, rx)) => {
                let last = replay.last().map_or(since_seq, |e| e.seq);
                for e in replay {
                    let msg = RunnerToServer::SessionEvent {
                        session_id: self.session_id,
                        epoch: self.epoch.clone(),
                        seq: e.seq,
                        event: e.event,
                        replay_of: Some(id),
                    };
                    if !self.send(msg).await {
                        return None;
                    }
                }
                self.last_sent = last;
                let msg = RunnerToServer::ResyncResult {
                    id,
                    session_id: self.session_id,
                    status: ResyncStatus::Replayed,
                    last_seq: last,
                    epoch: self.epoch.clone(),
                };
                self.send(msg).await.then_some(rx)
            }
            Err(Error::Gap(gap)) => {
                // Subscribe first, then read the newest seq. An event after that seq
                // is published after the subscription, so the new receiver gets it.
                let rx = sup.subscribe(&self.key).ok()?;
                let last = sup.status(&self.key).await.map_or(gap.last, |s| s.last_seq);
                self.last_sent = last;
                self.refresh_after_loss().await;
                let msg = RunnerToServer::ResyncResult {
                    id,
                    session_id: self.session_id,
                    status: ResyncStatus::Gap,
                    last_seq: last,
                    epoch: self.epoch.clone(),
                };
                self.send(msg).await.then_some(rx)
            }
            Err(e) => {
                let msg = RunnerToServer::Error {
                    id: Some(id),
                    code: super::code_of(&e).to_owned(),
                    message: e.to_string(),
                };
                self.send(msg)
                    .await
                    .then_some(sup.subscribe(&self.key).ok()?)
            }
        }
    }

    /// The live receiver lagged. Replay from `last_sent` as live events.
    async fn recover(&mut self) -> Option<broadcast::Receiver<SeqEvent>> {
        let sup = &self.state.supervisor;
        match sup.subscribe_since(&self.key, self.last_sent) {
            Ok((replay, rx)) => {
                for e in replay {
                    if !self.live_event(e).await {
                        return None;
                    }
                }
                Some(rx)
            }
            Err(_) => {
                // The buffer lost events too. Skip to the end. The server sees
                // the jump in `seq` and resyncs, and then gets a `gap`.
                let rx = sup.subscribe(&self.key).ok()?;
                let last = sup.status(&self.key).await.ok()?.last_seq;
                tracing::warn!(session = %self.key, "event receiver lagged beyond the buffer");
                self.last_sent = last;
                // The events in between are lost. Read the state again, and send it
                // even if it did not change: its `last_seq` shows the jump to the
                // server, which then resyncs.
                self.refresh_after_loss().await;
                self.last_state = None;
                self.refresh_state(Some(last)).await.then_some(rx)
            }
        }
    }
}
