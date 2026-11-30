//! The terminals of the fixture (design-v2 section 8.3): a fake shell that echoes input.
//!
//! The terminal answers a typed line with `echo: <line>`. The line `exit` ends it with code 0.
//! It keeps its output with byte offsets and sends a replay on `subscribe`, like the real
//! server. The data is in memory.

use super::{St, authorized, id};
use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get};
use perry_protocol::client_ws::ServerMsg;
use perry_protocol::terminal::{self, size_is_valid};
use perry_protocol::{TerminalExitReason, TerminalId};
use serde_json::{Value, json};

/// The output that a fixture terminal keeps.
const KEEP: usize = 512 * 1024;
const PROMPT: &[u8] = b"$ ";

pub(crate) struct Term {
    id: String,
    session: String,
    title: String,
    created_at: String,
    /// The kept output and the offset of its first byte.
    buf: Vec<u8>,
    start: u64,
    line: Vec<u8>,
    pub cols: u16,
    pub rows: u16,
    /// `(id, name)` of the executor that holds the terminal.
    executor: Option<(String, String)>,
}

#[derive(Default)]
pub(crate) struct Terminals {
    items: Vec<Term>,
    made: u64,
}

impl Terminals {
    /// Remove all terminals. No client gets an event.
    pub(crate) fn clear(&mut self) {
        self.items.clear();
    }

    /// `true` if a terminal with this ID is open.
    pub(crate) fn is_open(&self, id: &str) -> bool {
        self.items.iter().any(|t| t.id == id)
    }

    /// `(id, cols, rows)` of each open terminal.
    pub(crate) fn sizes(&self) -> Vec<(String, u16, u16)> {
        self.items
            .iter()
            .map(|t| (t.id.clone(), t.cols, t.rows))
            .collect()
    }
}

impl Term {
    fn json(&self, exited: bool) -> Value {
        let mut v = json!({"id": self.id, "session_id": self.session, "title": self.title,
               "created_by": null, "created_at": self.created_at, "exited": exited});
        if let Some((id, name)) = &self.executor {
            v["executor_id"] = json!(id);
            v["executor_name"] = json!(name);
        }
        v
    }

    fn end(&self) -> u64 {
        self.start + self.buf.len() as u64
    }

    /// Add output. Returns the message for the live watchers.
    fn push(&mut self, bytes: &[u8]) -> ServerMsg {
        let offset = self.end();
        self.buf.extend_from_slice(bytes);
        if self.buf.len() > KEEP {
            let drop = self.buf.len() - KEEP;
            self.buf.drain(..drop);
            self.start += drop as u64;
        }
        ServerMsg::TerminalOutput {
            terminal_id: self.id.parse().expect("terminal id"),
            seq: offset,
            data: terminal::encode(bytes),
        }
    }

    /// The replay: the kept output. When old output was dropped, it starts after a new line.
    fn replay(&self) -> ServerMsg {
        let skip = if self.start == 0 {
            0
        } else {
            self.buf
                .iter()
                .position(|b| *b == b'\n')
                .map_or(self.buf.len(), |i| i + 1)
        };
        ServerMsg::TerminalReplay {
            terminal_id: self.id.parse().expect("terminal id"),
            seq: self.start + skip as u64,
            data: terminal::encode(&self.buf[skip..]),
        }
    }
}

pub(crate) fn routes() -> axum::Router<std::sync::Arc<super::Shared>> {
    axum::Router::new()
        .route("/api/v1/sessions/{s}/terminals", get(list).post(create))
        .route("/api/v1/terminals/{t}", delete(close))
}

fn bad(message: &str) -> Response {
    (
        StatusCode::BAD_REQUEST,
        axum::Json(json!({"code": "invalid_request", "message": message})),
    )
        .into_response()
}

fn missing() -> Response {
    (
        StatusCode::NOT_FOUND,
        r#"{"code":"not_found","message":"terminal not found"}"#,
    )
        .into_response()
}

async fn create(
    State(sh): St,
    h: HeaderMap,
    Path(s): Path<String>,
    axum::Json(req): axum::Json<Value>,
) -> Response {
    auth!(h);
    let (Some(cols), Some(rows)) = (
        req["cols"].as_u64().and_then(|v| u16::try_from(v).ok()),
        req["rows"].as_u64().and_then(|v| u16::try_from(v).ok()),
    ) else {
        return bad("cols and rows are required");
    };
    if !size_is_valid(cols, rows) {
        return bad("the size is outside the limits");
    }
    let mut st = sh.state.lock().unwrap();
    if !st.sessions.iter().any(|x| x["id"] == s) {
        return missing();
    }
    let mut executor = None;
    if let Some(wanted) = req["executor"].as_str() {
        let workspace = st
            .sessions
            .iter()
            .find(|x| x["id"] == s)
            .map(|x| x["workspace_id"].clone());
        let Some(found) = st.executors.find(wanted) else {
            return (
                StatusCode::NOT_FOUND,
                r#"{"code":"not_found","message":"no such runner"}"#,
            )
                .into_response();
        };
        let allowed = workspace
            .and_then(|w| w.as_str().map(str::to_owned))
            .is_some_and(|w| super::executors::Executors::allows(found, &w));
        if !allowed {
            return (
                StatusCode::FORBIDDEN,
                r#"{"code":"forbidden","message":"the workspace cannot use this runner"}"#,
            )
                .into_response();
        }
        if found["status"] != "online" {
            return (
                StatusCode::CONFLICT,
                r#"{"code":"executor_offline","message":"the runner is offline"}"#,
            )
                .into_response();
        }
        executor = Some((
            wanted.to_owned(),
            found["name"].as_str().unwrap_or("").to_owned(),
        ));
    }
    st.terminals.made += 1;
    let n = st.terminals.made;
    let mut term = Term {
        id: id(5000 + n),
        session: s,
        title: format!("Terminal {n}"),
        created_at: "2026-03-05T00:00:00Z".to_owned(),
        buf: Vec::new(),
        start: 0,
        line: Vec::new(),
        cols,
        rows,
        executor,
    };
    term.push(b"Perry fixture terminal\r\n$ ");
    let body = term.json(false);
    st.terminals.items.push(term);
    axum::Json(body).into_response()
}

async fn list(State(sh): St, h: HeaderMap, Path(s): Path<String>) -> Response {
    auth!(h);
    let st = sh.state.lock().unwrap();
    let items: Vec<Value> = st
        .terminals
        .items
        .iter()
        .filter(|t| t.session == s)
        .map(|t| t.json(false))
        .collect();
    axum::Json(json!({ "items": items })).into_response()
}

async fn close(State(sh): St, h: HeaderMap, Path(t): Path<String>) -> Response {
    auth!(h);
    let mut st = sh.state.lock().unwrap();
    let Some(i) = st.terminals.items.iter().position(|x| x.id == t) else {
        return missing();
    };
    let term = st.terminals.items.remove(i);
    let tabs = st.panel_tabs.remove_terminal(&term.session, &term.id);
    drop(st);
    let _ = sh.tx.send(exited(&term, None, TerminalExitReason::Closed));
    if let Some(event) = tabs {
        let _ = sh.tx.send(event);
    }
    axum::Json(term.json(true)).into_response()
}

fn exited(term: &Term, code: Option<i32>, reason: TerminalExitReason) -> ServerMsg {
    ServerMsg::TerminalExited {
        terminal_id: term.id.parse().expect("terminal id"),
        code,
        reason,
    }
}

/// The replay for a client that subscribed to `terminal:<id>`.
pub(crate) fn replay(sh: &super::Shared, terminal: TerminalId) -> Option<ServerMsg> {
    let st = sh.state.lock().unwrap();
    st.terminals
        .items
        .iter()
        .find(|t| t.id == terminal.to_string())
        .map(Term::replay)
}

/// Typed bytes: echo them like a terminal and answer a finished line.
pub(crate) fn input(sh: &super::Shared, terminal: TerminalId, bytes: &[u8]) {
    let mut st = sh.state.lock().unwrap();
    let Some(i) = st
        .terminals
        .items
        .iter()
        .position(|t| t.id == terminal.to_string())
    else {
        return;
    };
    let mut out: Vec<u8> = Vec::new();
    let mut exit = false;
    {
        let term = &mut st.terminals.items[i];
        for &b in bytes {
            match b {
                b'\r' | b'\n' => {
                    out.extend_from_slice(b"\r\n");
                    let line = String::from_utf8_lossy(&term.line).into_owned();
                    term.line.clear();
                    if line.trim() == "exit" {
                        exit = true;
                        break;
                    }
                    if !line.trim().is_empty() {
                        out.extend_from_slice(format!("echo: {line}\r\n").as_bytes());
                    }
                    out.extend_from_slice(PROMPT);
                }
                0x7f => {
                    if term.line.pop().is_some() {
                        out.extend_from_slice(b"\x08 \x08");
                    }
                }
                _ => {
                    term.line.push(b);
                    out.push(b);
                }
            }
        }
    }
    if !out.is_empty() {
        let msg = st.terminals.items[i].push(&out);
        let _ = sh.tx.send(msg);
    }
    if exit {
        let term = st.terminals.items.remove(i);
        let tabs = st.panel_tabs.remove_terminal(&term.session, &term.id);
        let _ = sh
            .tx
            .send(exited(&term, Some(0), TerminalExitReason::Exited));
        if let Some(event) = tabs {
            let _ = sh.tx.send(event);
        }
    }
}

/// A resize from a client. The fixture only records it.
pub(crate) fn resize(sh: &super::Shared, terminal: TerminalId, cols: u16, rows: u16) {
    if !size_is_valid(cols, rows) {
        return;
    }
    let mut st = sh.state.lock().unwrap();
    if let Some(t) = st
        .terminals
        .items
        .iter_mut()
        .find(|t| t.id == terminal.to_string())
    {
        t.cols = cols;
        t.rows = rows;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn term() -> Term {
        Term {
            id: id(1),
            session: id(10),
            title: "T".into(),
            created_at: "x".into(),
            buf: Vec::new(),
            start: 0,
            line: Vec::new(),
            cols: 80,
            rows: 24,
            executor: None,
        }
    }

    #[test]
    fn the_replay_starts_after_a_new_line_when_old_output_is_gone() {
        let mut t = term();
        for _ in 0..(KEEP / 10 + 10) {
            t.push(b"0123456789\n");
        }
        let ServerMsg::TerminalReplay { seq, data, .. } = t.replay() else {
            panic!()
        };
        assert!(seq > 0);
        let bytes = terminal::decode(&data).unwrap();
        assert!(bytes.starts_with(b"0123456789\n"));
        assert_eq!(seq + bytes.len() as u64, t.end());
    }

    #[test]
    fn output_offsets_follow_each_other() {
        let mut t = term();
        let ServerMsg::TerminalOutput { seq: a, .. } = t.push(b"abc") else {
            panic!()
        };
        let ServerMsg::TerminalOutput { seq: b, .. } = t.push(b"de") else {
            panic!()
        };
        assert_eq!((a, b), (0, 3));
    }
}
