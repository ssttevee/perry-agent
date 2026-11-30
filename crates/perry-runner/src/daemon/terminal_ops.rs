//! The terminal requests of one connection (design-v2 section 8.3).
//!
//! A connection watches a terminal through one forwarder task. The first `terminal_subscribe`
//! starts it. The forwarder sends the replay first and then the live output. A later
//! `terminal_subscribe` of the same connection sends only a new replay. The live stream goes
//! on without a break, and the receiver skips the bytes that the replay already holds.

use std::collections::HashMap;
use std::sync::Mutex;

use perry_protocol::runner::RunnerToServer;
use perry_protocol::terminal::{decode, encode};
use perry_protocol::{RequestId, TerminalId};
use tokio::sync::{broadcast, mpsc};
use tokio::task::AbortHandle;

use super::OpError;
use crate::terminal::{Replay, Subscription, TerminalError, TerminalEvent};

impl From<TerminalError> for OpError {
    fn from(e: TerminalError) -> Self {
        OpError::new(e.code, e.message)
    }
}

/// The terminals that one connection watches.
#[derive(Default)]
pub(super) struct Watched {
    forwarders: Mutex<HashMap<TerminalId, AbortHandle>>,
}

impl Watched {
    /// Is a forwarder running for this terminal?
    pub fn is_watching(&self, id: TerminalId) -> bool {
        self.forwarders
            .lock()
            .expect("watched lock")
            .get(&id)
            .is_some_and(|h| !h.is_finished())
    }

    /// Start the forwarder of a terminal. It sends the replay for request `id` first.
    pub fn start(
        &self,
        out: mpsc::Sender<RunnerToServer>,
        id: RequestId,
        terminal_id: TerminalId,
        replay: Replay,
        subscription: Subscription,
    ) {
        let task = tokio::spawn(forward(out, id, terminal_id, replay, subscription));
        self.forwarders
            .lock()
            .expect("watched lock")
            .insert(terminal_id, task.abort_handle());
    }

    /// Stop the live output of a terminal. The watcher count of the terminal falls.
    pub fn stop(&self, terminal_id: TerminalId) {
        if let Some(handle) = self
            .forwarders
            .lock()
            .expect("watched lock")
            .remove(&terminal_id)
        {
            handle.abort();
        }
    }

    /// Stop all forwarders (the connection ended).
    pub fn stop_all(&self) {
        for (_, handle) in self.forwarders.lock().expect("watched lock").drain() {
            handle.abort();
        }
    }
}

pub(super) fn replay_msg(
    id: RequestId,
    terminal_id: TerminalId,
    replay: &Replay,
) -> RunnerToServer {
    RunnerToServer::TerminalReplay {
        id,
        terminal_id,
        offset: replay.offset,
        data: encode(&replay.data),
        start_size: Some(replay.start_size),
        resizes: replay.resizes.clone(),
    }
}

async fn forward(
    out: mpsc::Sender<RunnerToServer>,
    id: RequestId,
    terminal_id: TerminalId,
    replay: Replay,
    mut subscription: Subscription,
) {
    if out
        .send(replay_msg(id, terminal_id, &replay))
        .await
        .is_err()
    {
        return;
    }
    loop {
        let msg = match subscription.events.recv().await {
            Ok(TerminalEvent::Output { offset, data }) => RunnerToServer::TerminalOutput {
                terminal_id,
                offset,
                data: encode(&data),
            },
            Ok(TerminalEvent::Resize { offset, cols, rows }) => RunnerToServer::TerminalResized {
                terminal_id,
                offset,
                cols,
                rows,
            },
            Ok(TerminalEvent::Exited { code, reason }) => {
                let _ = out
                    .send(RunnerToServer::TerminalExited {
                        terminal_id,
                        code,
                        reason,
                    })
                    .await;
                return;
            }
            // The receiver lagged. The next chunk has a larger offset, so the server sees
            // the loss and asks for a new replay.
            Err(broadcast::error::RecvError::Lagged(_)) => continue,
            Err(broadcast::error::RecvError::Closed) => return,
        };
        if out.send(msg).await.is_err() {
            return;
        }
    }
}

/// Decode the `data` of an input message.
pub(super) fn input_bytes(data: &str) -> Option<Vec<u8>> {
    decode(data)
}
