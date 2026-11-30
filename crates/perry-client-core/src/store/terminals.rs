//! Terminal commands and state of the store (design-v2 section 8.3). See `crate::terminal`.

use perry_protocol::rest::CreateTerminalRequest;
use perry_protocol::terminal::size_is_valid;
use perry_protocol::{Terminal, TerminalExitReason, TerminalId};

use super::{Change, ClientStore, Inner};
use crate::actor::ActorCmd;
use crate::error::{Error, Result};
use crate::ids::{ServerId, SessionKey, TerminalKey};
use crate::terminal::{Action, TerminalEvent, TerminalState};

impl Inner {
    fn with_terminal<R>(
        &self,
        key: TerminalKey,
        f: impl FnOnce(&mut TerminalState) -> R,
    ) -> Option<R> {
        let mut map = self.terminals.lock().unwrap();
        let state = map.get_mut(&key)?;
        let result = f(state);
        if state.has_events() {
            drop(map);
            self.notify(Change::Terminal(key));
        }
        Some(result)
    }

    /// The terminals that the UI watches on a server.
    pub fn watched_terminals(&self, server: ServerId) -> Vec<TerminalId> {
        self.terminals
            .lock()
            .unwrap()
            .keys()
            .filter(|k| k.server == server)
            .map(|k| k.id)
            .collect()
    }

    /// Wait for a replay (the connection is new, or a new subscribe starts).
    pub fn terminal_restart(&self, key: TerminalKey) {
        self.with_terminal(key, TerminalState::restart);
    }

    pub fn terminal_replay(&self, key: TerminalKey, offset: u64, data: Vec<u8>) {
        self.with_terminal(key, |t| t.on_replay(offset, data));
    }

    pub fn terminal_output(&self, key: TerminalKey, offset: u64, data: Vec<u8>) -> Action {
        self.with_terminal(key, |t| t.on_output(offset, data))
            .unwrap_or(Action::None)
    }

    pub fn terminal_gap(&self, key: TerminalKey) -> Action {
        self.with_terminal(key, TerminalState::on_gap)
            .unwrap_or(Action::None)
    }

    pub fn terminal_exited(&self, key: TerminalKey, code: Option<i32>, reason: TerminalExitReason) {
        self.with_terminal(key, |t| t.on_exited(code, reason));
    }
}

impl ClientStore {
    fn terminal_cmd(&self, server: ServerId, cmd: ActorCmd) -> Result<()> {
        self.inner
            .with(server, |s| {
                let _ = s.cmd.unbounded_send(cmd);
            })
            .ok_or(Error::UnknownServer(server))
    }

    /// Make a terminal (a shell in the `cwd` of the session). Needs the `Edit` right.
    pub async fn create_terminal(
        &self,
        session: SessionKey,
        cols: u16,
        rows: u16,
    ) -> Result<Terminal> {
        check_size(cols, rows)?;
        let api = self.inner.require_api(session.server)?;
        api.create_terminal(
            session.id,
            &CreateTerminalRequest {
                cols,
                rows,
                executor: None,
            },
        )
        .await
    }

    /// The open terminals of a session.
    pub async fn terminals(&self, session: SessionKey) -> Result<Vec<Terminal>> {
        self.inner
            .require_api(session.server)?
            .terminals(session.id)
            .await
    }

    /// Close a terminal. Needs the `Edit` right. The watch of the terminal ends with the
    /// `Exited` event.
    pub async fn close_terminal(&self, key: TerminalKey) -> Result<Terminal> {
        self.inner
            .require_api(key.server)?
            .close_terminal(key.id)
            .await
    }

    /// Watch a terminal: subscribe to `terminal:<id>` and queue its events. The server sends a
    /// replay first. Each time events are ready, the store sends [`Change::Terminal`]. Call
    /// [`ClientStore::take_terminal_events`] then. The watch survives lost connections: the UI
    /// gets a new `Replay` after each reconnect.
    pub fn watch_terminal(&self, key: TerminalKey) -> Result<()> {
        self.inner
            .terminals
            .lock()
            .unwrap()
            .insert(key, TerminalState::default());
        self.terminal_cmd(key.server, ActorCmd::WatchTerminal(key.id))
    }

    /// Stop to watch a terminal. The queued events are dropped.
    pub fn unwatch_terminal(&self, key: TerminalKey) {
        self.inner.terminals.lock().unwrap().remove(&key);
        let _ = self.terminal_cmd(key.server, ActorCmd::UnwatchTerminal(key.id));
    }

    /// Take the queued events of a watched terminal, in order.
    pub fn take_terminal_events(&self, key: TerminalKey) -> Vec<TerminalEvent> {
        self.inner
            .terminals
            .lock()
            .unwrap()
            .get_mut(&key)
            .map(TerminalState::take)
            .unwrap_or_default()
    }

    /// Type into a terminal. Needs the `Edit` right. The call does not wait for the server.
    /// Input is lost while the connection is down.
    pub fn terminal_input(&self, key: TerminalKey, data: &[u8]) -> Result<()> {
        self.terminal_cmd(key.server, ActorCmd::TerminalInput(key.id, data.to_vec()))
    }

    /// Tell the server the size of the visible terminal view in cells. Only a client with the
    /// `Edit` right and a visible terminal tab should send this. The limits are 2 to 500
    /// columns and 1 to 200 rows.
    pub fn terminal_resize(&self, key: TerminalKey, cols: u16, rows: u16) -> Result<()> {
        check_size(cols, rows)?;
        self.terminal_cmd(key.server, ActorCmd::TerminalResize(key.id, cols, rows))
    }
}

pub(super) fn check_size(cols: u16, rows: u16) -> Result<()> {
    if size_is_valid(cols, rows) {
        Ok(())
    } else {
        Err(Error::Api {
            status: 400,
            code: "invalid_request".to_owned(),
            message: "the terminal size is outside the limits".to_owned(),
        })
    }
}
