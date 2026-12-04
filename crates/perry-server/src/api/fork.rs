//! Fork from a message (WI-064, design-v4 section 7.4): `POST /sessions/{s}/fork`.
//!
//! The new session is top-level and has no parent link. It has the project and the model of the
//! source. A worktree session gets a new worktree at the commit of HEAD of the source worktree
//! (uncommitted changes stay behind). A chat gets a new chat directory. A checkout session
//! shares the project checkout, like each other checkout session.
//!
//! The source lock is held from the check of the source until the new session is stored, so an
//! archive or a delete of the source cannot run in between. The lock of the new row is taken
//! after it (the lock order of `side_chats.rs`).

use axum::Json;
use axum::extract::State;
use axum::http::StatusCode;
use perry_protocol::{ForkSessionRequest, ForkSessionResponse, SessionId, WorkspaceId};

use super::error::{ApiErr, ApiResult};
use super::extract::{Auth, Body, Path};
use super::mapping;
use super::runner::{ForkSession, RunnerError};
use super::sessions::{chat_dir_path, new_slug, undo_worktree};
use super::state::AppState;
use crate::db::{self, Action, NewSession, NewWorktree, SessionTrigger, UpdateSession};

/// The longest title that a fork gets from its source.
const TITLE_MAX_CHARS: usize = 80;

/// What the new session needs besides its row.
enum Place {
    /// The project checkout of the source. Nothing to make.
    Checkout {
        cwd: String,
    },
    Worktree(Box<(db::Project, db::Worktree)>),
    Chat {
        slug: String,
        cwd: String,
    },
}

impl Place {
    fn cwd(&self) -> &str {
        match self {
            Self::Checkout { cwd } | Self::Chat { cwd, .. } => cwd,
            Self::Worktree(parts) => &parts.1.path,
        }
    }
}

pub async fn fork(
    State(st): State<AppState>,
    Auth(user): Auth,
    Path(sid): Path<SessionId>,
    Body(req): Body<ForkSessionRequest>,
) -> ApiResult<(StatusCode, Json<ForkSessionResponse>)> {
    if req.entry_id.is_empty()
        || req.entry_id.len() > 128
        || req.entry_id.chars().any(char::is_control)
    {
        return Err(ApiErr::bad_request("entry_id is not valid"));
    }
    let (source, _) = st
        .session_access(&user, &sid.to_string(), Action::UseSessions, true)
        .await?;
    let lock = st.parent_lock(&source.id);
    let _guard = lock.lock().await;
    // The archive or the delete of the source can have run while we waited for the lock.
    let source = st
        .db
        .get_session(&source.id)
        .await?
        .ok_or_else(|| ApiErr::not_found("session"))?;
    if source.archived_at.is_some() {
        return Err(ApiErr::conflict("the session is archived"));
    }
    if source.is_child() {
        return Err(ApiErr::conflict("a delegate or side chat cannot be forked"));
    }
    let Some(parent_file) = source.pi_session_file.clone() else {
        return Err(ApiErr::conflict("the session has no messages yet"));
    };
    let ws: WorkspaceId = mapping::id(&source.workspace_id)?;
    let place = prepare(&st, ws, &source).await?;

    // One workspace-wide step: choose the title and store the row, so that two forks of
    // different sources do not pick the same number.
    static TITLE_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
    let title_guard = TITLE_LOCK.lock().await;
    let title = match unique_title(
        &st,
        &source,
        &user.user_id,
        fork_title(source.title.as_deref()),
    )
    .await
    {
        Ok(title) => title,
        Err(err) => {
            undo_place(&st, ws, &place).await;
            return Err(err);
        }
    };
    let created = st
        .db
        .create_session(NewSession {
            workspace_id: source.workspace_id.clone(),
            project_id: source.project_id.clone(),
            title,
            cwd: place.cwd().to_owned(),
            worktree_id: match &place {
                Place::Worktree(parts) => Some(parts.1.id.clone()),
                _ => None,
            },
            model: source.model.clone(),
            trigger: SessionTrigger::Manual,
            schedule_run_id: None,
            created_by: user.user_id.clone(),
            client_request_id: None,
            // A fork of a private session is private (the user is the owner).
            private: source.private,
        })
        .await;
    drop(title_guard);
    let row = match created {
        Ok(row) => row,
        Err(err) => {
            undo_place(&st, ws, &place).await;
            return Err(err.into());
        }
    };
    let new_sid: SessionId = mapping::id(&row.id)?;
    // Nothing that runs on the new row can start before this call has stored the file.
    let new_lock = st.parent_lock(&row.id);
    let _new_guard = new_lock.lock().await;

    let forked = match st
        .runner
        .fork_session(
            ws,
            ForkSession {
                session_id: new_sid,
                cwd: row.cwd.clone(),
                parent_pi_session_file: parent_file,
                entry_id: req.entry_id.clone(),
                model: source.model.clone(),
                env: super::git_author::session_env(&st, &row).await,
            },
        )
        .await
    {
        Ok(forked) => forked,
        Err(err) => {
            rollback(&st, ws, &row, &place).await;
            return Err(fork_err(err));
        }
    };
    let row = match st
        .db
        .update_session(
            &row.id,
            UpdateSession {
                pi_session_id: Some(forked.pi_session_id),
                pi_session_file: Some(forked.pi_session_file),
                forked_from: Some(Some(source.id.clone())),
                ..Default::default()
            },
        )
        .await
    {
        Ok(row) => row,
        Err(err) => {
            // Pi runs, but the client has no session. Stop it and roll back.
            rollback(&st, ws, &row, &place).await;
            return Err(err.into());
        }
    };
    st.publish_session_updated(&row).await;
    Ok((
        StatusCode::CREATED,
        Json(ForkSessionResponse {
            session: st.session_view(&row).await?,
            text: forked.text,
        }),
    ))
}

/// Make the worktree or the chat directory of the new session.
async fn prepare(st: &AppState, ws: WorkspaceId, source: &db::Session) -> ApiResult<Place> {
    let Some(project_id) = &source.project_id else {
        // A chat: a new directory. A chat slug has 128 random bits.
        let slug = format!("c-{}", db::new_id().replace('-', ""));
        st.runner
            .chat_dir(
                ws,
                perry_protocol::runner::ChatDirOp::Create { slug: slug.clone() },
            )
            .await?;
        return Ok(Place::Chat {
            cwd: chat_dir_path(st, &slug),
            slug,
        });
    };
    let project = st
        .db
        .get_project(project_id)
        .await?
        .ok_or_else(|| ApiErr::not_found("project"))?;
    if project.archived_at.is_some() {
        return Err(ApiErr::conflict("the project is archived"));
    }
    let Some(worktree_id) = &source.worktree_id else {
        return Ok(Place::Checkout {
            cwd: source.cwd.clone(),
        });
    };
    let from = st
        .db
        .get_worktree(worktree_id)
        .await?
        .filter(|w| w.removed_at.is_none())
        .ok_or_else(|| ApiErr::conflict("the worktree of the session is removed"))?;
    let slug = new_slug();
    let path = format!("{}/worktrees/{}/{slug}", st.ws_root, project.slug);
    let branch = format!("perry/{slug}");
    let added = st
        .runner
        .git(
            ws,
            perry_protocol::runner::GitOp::WorktreeFork {
                repo_path: project.path.clone(),
                worktree_path: path.clone(),
                branch: branch.clone(),
                from_worktree_path: from.path.clone(),
            },
        )
        .await
        .map_err(fork_err)?;
    let base_commit = match added {
        perry_protocol::runner::GitResult::WorktreeAdd { base_commit } => base_commit,
        _ => None,
    };
    // The merge and the status use the base branch of the source worktree.
    let created = st
        .db
        .create_worktree(NewWorktree {
            project_id: project.id.clone(),
            path: path.clone(),
            branch: branch.clone(),
            base_branch: from.base_branch.clone(),
            base_commit,
        })
        .await;
    match created {
        Ok(worktree) => Ok(Place::Worktree(Box::new((project, worktree)))),
        Err(err) => {
            super::sessions::remove_worktree_best_effort(
                st,
                ws,
                &project,
                &path,
                &branch,
                &from.base_branch,
            )
            .await;
            Err(err.into())
        }
    }
}

/// Remove what `prepare` made. A checkout has nothing to remove.
async fn undo_place(st: &AppState, ws: WorkspaceId, place: &Place) {
    match place {
        Place::Checkout { .. } => {}
        Place::Worktree(parts) => {
            undo_worktree(st, ws, &parts.0, Some(&parts.1)).await;
        }
        Place::Chat { slug, .. } => {
            if let Err(err) = st
                .runner
                .chat_dir(
                    ws,
                    perry_protocol::runner::ChatDirOp::Remove { slug: slug.clone() },
                )
                .await
            {
                tracing::warn!(%err, "cannot remove the directory of a chat fork that failed");
            }
        }
    }
}

/// Remove a failed fork: its pi process, its row and its place. The source is not touched.
async fn rollback(st: &AppState, ws: WorkspaceId, row: &db::Session, place: &Place) {
    if let Ok(sid) = mapping::id::<SessionId>(&row.id)
        && let Err(err) = st.runner.remove_session(ws, sid).await
    {
        tracing::debug!(%err, session = %row.id, "cannot remove a failed fork in the runner");
    }
    if let Err(err) = st.db.delete_session(&row.id).await {
        tracing::error!(%err, session = %row.id, "cannot roll back a fork");
        // The row stays. Show it as an error, so that it does not look alive. Keep its place.
        st.set_status(row, db::SessionStatus::Error).await;
        return;
    }
    undo_place(st, ws, place).await;
}

/// The title of a fork: "Fork of <title>". `None` when the source has no title.
fn fork_title(source: Option<&str>) -> Option<String> {
    let title = source?.trim();
    (!title.is_empty()).then(|| {
        let text: String = title.chars().take(TITLE_MAX_CHARS).collect();
        format!("Fork of {text}")
    })
}

/// Make the title different from the titles of the other sessions of the workspace: a second
/// fork of "X" is "Fork of X (2)", a third one "Fork of X (3)". A missing title stays missing.
async fn unique_title(
    st: &AppState,
    source: &db::Session,
    user_id: &str,
    title: Option<String>,
) -> ApiResult<Option<String>> {
    let Some(base) = title else { return Ok(None) };
    let rows = st
        .db
        .list_sessions(db::SessionFilter {
            delegates: db::DelegateFilter::Exclude,
            workspace_id: Some(source.workspace_id.clone()),
            archived: Some(false),
            // The titles of the private sessions of other users stay hidden.
            viewer: Some(user_id.to_owned()),
            ..Default::default()
        })
        .await?;
    let taken: std::collections::HashSet<&str> =
        rows.iter().filter_map(|r| r.title.as_deref()).collect();
    Ok(Some(next_free(&base, &taken)))
}

fn next_free(base: &str, taken: &std::collections::HashSet<&str>) -> String {
    if !taken.contains(base) {
        return base.to_owned();
    }
    (2..)
        .map(|n| format!("{base} ({n})"))
        .find(|t| !taken.contains(t.as_str()))
        .expect("an unbounded range has a free number")
}

/// Map the error of a fork request. These codes have a meaning for the client.
fn fork_err(err: RunnerError) -> ApiErr {
    match err {
        RunnerError::Rejected { code, .. } if code == "unsupported" => ApiErr::new(
            StatusCode::NOT_IMPLEMENTED,
            "runner_outdated",
            "the workspace container is too old for this feature: recreate the workspace container",
        ),
        RunnerError::Rejected { code, message } if code == "fork_cancelled" => {
            ApiErr::new(StatusCode::CONFLICT, "fork_cancelled", message)
        }
        RunnerError::Rejected { code, message } if code == "invalid_input" => {
            ApiErr::new(StatusCode::CONFLICT, "invalid_entry", message)
        }
        RunnerError::Rejected { code, .. } if code == "not_found" => {
            ApiErr::conflict("the session has no messages yet")
        }
        other => other.into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_repeated_title_gets_a_number() {
        let none = std::collections::HashSet::new();
        assert_eq!(next_free("Fork of X", &none), "Fork of X");
        let one: std::collections::HashSet<&str> = ["Fork of X"].into();
        assert_eq!(next_free("Fork of X", &one), "Fork of X (2)");
        let two: std::collections::HashSet<&str> = ["Fork of X", "Fork of X (2)"].into();
        assert_eq!(next_free("Fork of X", &two), "Fork of X (3)");
    }

    #[test]
    fn the_title_of_a_fork() {
        assert_eq!(fork_title(None), None);
        assert_eq!(fork_title(Some("  ")), None);
        assert_eq!(
            fork_title(Some("Fix bug")).as_deref(),
            Some("Fork of Fix bug")
        );
        let long = "x".repeat(200);
        assert_eq!(fork_title(Some(&long)).unwrap().chars().count(), 80 + 8);
    }
}
