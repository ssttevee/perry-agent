//! The shared tab list of the right panel (WI-097, design v6 section 11.3).
//!
//! All users that can see a session share one tab list. The server keeps one row for each
//! session with a revision. A client sends the full list with the revision that it knows. On
//! a conflict the server answers 409 with the current list.
//!
//! # Terminal tabs
//!
//! A terminal that ends by an exit or a close is removed from the list by the server, once
//! (`pump_terminal_exits`). The registry sends each end only once, so the clients do not race
//! to remove the tab. A client that adds a terminal tab that is not open on the server gets
//! the tab dropped, and the server checks again after the write (the terminal can end between
//! the check and the write). A terminal that ended for another reason (timeout, runner
//! restart, executor lost) keeps its tab, so that the clients show the reason. Each user can
//! close that tab, and the close is a normal edit of the list.

use std::collections::HashSet;
use std::sync::Weak;

use axum::Json;
use axum::extract::State;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use perry_protocol::client_ws::ServerMsg;
use perry_protocol::rest::*;
use perry_protocol::{self as p, SessionId, TerminalId, Topic, WorkspaceId};
use tokio::sync::mpsc::UnboundedReceiver;

use super::error::{ApiErr, ApiResult};
use super::extract::{Auth, Body, Path};
use super::mapping;
use super::state::{AppState, StateInner};
use crate::db::{Action, PanelTabsWrite, StoredPanelTabs};

/// The most tabs in one list.
pub const MAX_TABS: usize = 200;
/// The longest path of a file tab.
const MAX_PATH_BYTES: usize = 4096;
/// How many times a removal tries again after a conflict.
const REMOVE_TRIES: usize = 16;
/// How many times the exit pump runs a removal that failed.
const REMOVE_ATTEMPTS: u32 = 5;

fn decode(stored: &StoredPanelTabs) -> ApiResult<p::PanelTabs> {
    let tabs = serde_json::from_str(&stored.tabs)
        .map_err(|e| ApiErr::internal(format!("stored panel tabs: {e}")))?;
    Ok(p::PanelTabs {
        tabs,
        rev: stored.rev.max(0) as u64,
    })
}

fn encode(tabs: &[p::PanelTab]) -> ApiResult<String> {
    serde_json::to_string(tabs).map_err(|e| ApiErr::internal(format!("panel tabs: {e}")))
}

/// Remove the second and later copies of a tab. The order of the other tabs stays.
fn dedup(tabs: Vec<p::PanelTab>) -> Vec<p::PanelTab> {
    let mut seen = HashSet::new();
    tabs.into_iter()
        .filter(|t| seen.insert(t.clone()))
        .collect()
}

/// Send the tab list. The event of a private session goes only to its owner.
async fn publish(st: &AppState, workspace: WorkspaceId, session: SessionId, list: &p::PanelTabs) {
    let row = match st.db.get_session(&session.to_string()).await {
        Ok(Some(row)) => row,
        // The session is gone: nobody needs the list.
        Ok(None) => return,
        Err(err) => {
            tracing::error!(%err, "cannot read a session to publish its panel tabs");
            return;
        }
    };
    st.publish_for_session(
        &row,
        workspace,
        &[Topic::Workspace(workspace), Topic::Session(session)],
        &ServerMsg::PanelTabs {
            session_id: session,
            tabs: list.tabs.clone(),
            rev: list.rev,
        },
    );
}

/// `GET /sessions/{s}/panel-tabs`.
pub async fn get(
    State(st): State<AppState>,
    Auth(user): Auth,
    Path(sid): Path<SessionId>,
) -> ApiResult<Json<p::PanelTabs>> {
    st.session_access(&user, &sid.to_string(), Action::View, false)
        .await?;
    let stored = st.db.get_panel_tabs(&sid.to_string()).await?;
    Ok(Json(decode(&stored)?))
}

/// `PUT /sessions/{s}/panel-tabs`: store the list if `rev` is the current revision. A list
/// that is equal to the stored list changes nothing and gives no event.
pub async fn put(
    State(st): State<AppState>,
    Auth(user): Auth,
    Path(sid): Path<SessionId>,
    Body(req): Body<PutPanelTabs>,
) -> ApiResult<Response> {
    let (row, _) = st
        .session_access(&user, &sid.to_string(), Action::View, false)
        .await?;
    if req.tabs.len() > MAX_TABS {
        return Err(ApiErr::bad_request("too many tabs"));
    }
    if req.tabs.iter().any(
        |t| matches!(t, p::PanelTab::File(path) if path.is_empty() || path.len() > MAX_PATH_BYTES),
    ) {
        return Err(ApiErr::bad_request("a file tab has a bad path"));
    }
    let workspace = mapping::id::<WorkspaceId>(&row.workspace_id)?;
    let current = decode(&st.db.get_panel_tabs(&row.id).await?)?;
    if current.rev != req.rev {
        return Ok((StatusCode::CONFLICT, Json(current)).into_response());
    }
    let wanted = dedup(req.tabs);
    // A new terminal tab must point to a terminal that is open now.
    let known: HashSet<&p::PanelTab> = current.tabs.iter().collect();
    let tabs: Vec<p::PanelTab> = wanted
        .iter()
        .filter(|t| match t {
            p::PanelTab::Terminal(id) => known.contains(t) || terminal_is_open(&st, sid, *id),
            _ => true,
        })
        .cloned()
        .collect();
    if tabs == current.tabs {
        return Ok(Json(current).into_response());
    }
    let list = match st
        .db
        .put_panel_tabs(&row.id, &encode(&tabs)?, req.rev as i64)
        .await?
    {
        PanelTabsWrite::Saved(rev) => p::PanelTabs {
            tabs,
            rev: rev as u64,
        },
        PanelTabsWrite::Conflict(stored) => {
            return Ok((StatusCode::CONFLICT, Json(decode(&stored)?)).into_response());
        }
    };
    publish(&st, workspace, sid, &list).await;
    // The terminal can have ended after the check and before the write. The exit sink did not
    // find the tab then, so this check removes it.
    let dead: Vec<TerminalId> = list
        .tabs
        .iter()
        .filter_map(|t| match t {
            p::PanelTab::Terminal(id) if !known.contains(t) && !terminal_is_open(&st, sid, *id) => {
                Some(*id)
            }
            _ => None,
        })
        .collect();
    if dead.is_empty() {
        return Ok(Json(list).into_response());
    }
    let after = remove_tabs(
        &st,
        workspace,
        sid,
        |t| matches!(t, p::PanelTab::Terminal(id) if dead.contains(id)),
    )
    .await?;
    Ok(Json(after.unwrap_or(list)).into_response())
}

fn terminal_is_open(st: &AppState, session: SessionId, id: TerminalId) -> bool {
    st.terminals
        .get(id)
        .is_some_and(|(terminal, _)| terminal.session_id == session)
}

/// Remove the tabs that `gone` selects. It does nothing, and sends no event, when no tab
/// matches. It tries again when another writer changes the list at the same time. It returns
/// the new list, or `None` when nothing changed.
pub(crate) async fn remove_tabs(
    st: &AppState,
    workspace: WorkspaceId,
    session: SessionId,
    gone: impl Fn(&p::PanelTab) -> bool,
) -> ApiResult<Option<p::PanelTabs>> {
    let id = session.to_string();
    for _ in 0..REMOVE_TRIES {
        let current = decode(&st.db.get_panel_tabs(&id).await?)?;
        let tabs: Vec<p::PanelTab> = current.tabs.iter().filter(|t| !gone(t)).cloned().collect();
        if tabs.len() == current.tabs.len() {
            return Ok(None);
        }
        match st
            .db
            .put_panel_tabs(&id, &encode(&tabs)?, current.rev as i64)
            .await?
        {
            PanelTabsWrite::Saved(rev) => {
                let list = p::PanelTabs {
                    tabs,
                    rev: rev as u64,
                };
                publish(st, workspace, session, &list).await;
                return Ok(Some(list));
            }
            PanelTabsWrite::Conflict(_) => continue,
        }
    }
    Err(ApiErr::conflict("the panel tabs change too fast"))
}

/// Remove the terminal tab of each terminal that exited or was closed. The registry sends
/// each end once.
pub(crate) async fn pump_terminal_exits(
    state: Weak<StateInner>,
    mut exits: UnboundedReceiver<(SessionId, TerminalId)>,
) {
    while let Some((session, terminal)) = exits.recv().await {
        let Some(inner) = state.upgrade() else { break };
        let st = AppState::from_inner(inner);
        // A database error or many conflicts must not lose the removal: try again a few times.
        for attempt in 1..=REMOVE_ATTEMPTS {
            match remove_terminal_tab(&st, session, terminal).await {
                Ok(()) => break,
                Err(err) if attempt == REMOVE_ATTEMPTS => {
                    tracing::warn!(%session, %terminal, code = err.code, message = %err.message, "panel tabs: cannot remove a terminal tab");
                }
                Err(_) => {
                    tokio::time::sleep(std::time::Duration::from_millis(250 * u64::from(attempt)))
                        .await
                }
            }
        }
    }
}

async fn remove_terminal_tab(
    st: &AppState,
    session: SessionId,
    terminal: TerminalId,
) -> ApiResult<()> {
    // A session that is gone took its tab list with it.
    let Some(row) = st.db.get_session(&session.to_string()).await? else {
        return Ok(());
    };
    let workspace = mapping::id::<WorkspaceId>(&row.workspace_id)?;
    remove_tabs(
        st,
        workspace,
        session,
        |t| matches!(t, p::PanelTab::Terminal(id) if *id == terminal),
    )
    .await?;
    Ok(())
}
