//! The shared panel tabs of the fixture (WI-097): `GET` and `PUT /sessions/{s}/panel-tabs` and
//! the `panel_tabs` event. The rules follow the real server: the write needs the known
//! revision (409 with the stored list otherwise), and a terminal that exits or closes loses its
//! tab at once.

use super::{St, authorized};
use axum::extract::{Path, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use perry_protocol::client_ws::ServerMsg;
use perry_protocol::rest::PutPanelTabs;
use perry_protocol::{PanelTab, PanelTabs, SessionId};
use std::collections::HashMap;
use std::sync::Arc;

/// The lists by session ID.
#[derive(Default)]
pub(crate) struct PanelTabsState {
    lists: HashMap<String, PanelTabs>,
    /// The writes that the fixture took: the session ID and the body.
    pub(crate) puts: Vec<(String, PutPanelTabs)>,
}

impl PanelTabsState {
    pub(crate) fn get(&self, session: &str) -> PanelTabs {
        self.lists.get(session).cloned().unwrap_or_default()
    }

    /// Store a list with the next revision. It returns the event for the clients.
    pub(crate) fn set(&mut self, session: &str, tabs: Vec<PanelTab>) -> Option<ServerMsg> {
        let rev = self.get(session).rev + 1;
        self.lists.insert(
            session.to_owned(),
            PanelTabs {
                tabs: tabs.clone(),
                rev,
            },
        );
        Some(ServerMsg::PanelTabs {
            session_id: session.parse::<SessionId>().ok()?,
            tabs,
            rev,
        })
    }

    /// Remove the tab of an ended terminal. It returns the event, or `None` when the list has
    /// no such tab.
    pub(crate) fn remove_terminal(&mut self, session: &str, terminal: &str) -> Option<ServerMsg> {
        let mut tabs = self.get(session).tabs;
        let before = tabs.len();
        tabs.retain(|t| !matches!(t, PanelTab::Terminal(id) if id.to_string() == terminal));
        (tabs.len() != before)
            .then(|| self.set(session, tabs))
            .flatten()
    }
}

pub(crate) fn routes() -> axum::Router<Arc<super::Shared>> {
    axum::Router::new().route(
        "/api/v1/sessions/{s}/panel-tabs",
        get(get_tabs).put(put_tabs),
    )
}

async fn get_tabs(State(sh): St, h: HeaderMap, Path(s): Path<String>) -> Response {
    auth!(h);
    let st = sh.state.lock().unwrap();
    axum::Json(st.panel_tabs.get(&s)).into_response()
}

async fn put_tabs(
    State(sh): St,
    h: HeaderMap,
    Path(s): Path<String>,
    axum::Json(req): axum::Json<PutPanelTabs>,
) -> Response {
    auth!(h);
    let (list, event) = {
        let mut st = sh.state.lock().unwrap();
        let current = st.panel_tabs.get(&s);
        if current.rev != req.rev {
            return (StatusCode::CONFLICT, axum::Json(current)).into_response();
        }
        // A new terminal tab must point to a terminal that is open.
        let tabs: Vec<PanelTab> = req
            .tabs
            .iter()
            .filter(|t| match t {
                PanelTab::Terminal(id) => {
                    current.tabs.contains(t) || st.terminals.is_open(&id.to_string())
                }
                _ => true,
            })
            .cloned()
            .collect();
        if tabs == current.tabs {
            return axum::Json(current).into_response();
        }
        st.panel_tabs.puts.push((s.clone(), req));
        let event = st.panel_tabs.set(&s, tabs);
        (st.panel_tabs.get(&s), event)
    };
    if let Some(event) = event {
        let _ = sh.tx.send(event);
    }
    axum::Json(list).into_response()
}
