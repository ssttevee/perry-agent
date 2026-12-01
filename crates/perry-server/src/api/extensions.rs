//! The extension discovery endpoints (design-v4 section 6, WI-059).
//!
//! - `GET /workspaces/{ws}/extensions?project=` (`View`): the extensions and packages that a pi
//!   session of the workspace (or of the project) loads, with the flags, commands, tools and the
//!   settings schema of each extension.
//! - `GET /extensions?workspace=` (instance admins): the same for the runner of one workspace.
//!   Discovery needs a runner. The page of the instance layer picks a workspace.
//!
//! The endpoints give no setting values and no flag values. A client reads and writes them with
//! the config file API of the layer (`settings.json`, the keys `packages`, `perryExtensionFlags`
//! and the settings key of each extension).
//!
//! A discovery that fails (a time limit, an extension that cannot load) is not an HTTP error:
//! the answer is 200 with the text in `errors`, so a page can show it next to the layer data.
//! An old runner gives 501 `runner_outdated`.

use axum::Json;
use axum::extract::{Query, State};
use perry_protocol::{ExtensionIssue, ExtensionsInfo, PackageInfo, ProjectId, WorkspaceId};
use serde::Deserialize;

use super::error::{ApiErr, ApiResult};
use super::extract::{Auth, Path};
use super::runner::RunnerError;
use super::state::AppState;
use crate::db::Action;

#[derive(Debug, Deserialize)]
pub struct ListQuery {
    #[serde(default)]
    pub project: Option<ProjectId>,
}

#[derive(Debug, Deserialize)]
pub struct GlobalQuery {
    #[serde(default)]
    pub workspace: Option<WorkspaceId>,
}

/// Remove `user:password@` from every URL in a text: `see https://user:token@host/x` becomes
/// `see https://host/x`. Other text stays. A package source can hold a token, and the text of a
/// discovery error can repeat the source. A viewer can read the answer.
pub fn scrub_credentials(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(at) = rest.find("://") {
        let (head, tail) = rest.split_at(at + 3);
        out.push_str(head);
        let end = tail
            .find(|c: char| {
                matches!(c, '/' | '?' | '#' | '"' | '\'' | '`' | ')') || c.is_whitespace()
            })
            .unwrap_or(tail.len());
        let authority = &tail[..end];
        match authority.rfind('@') {
            Some(i) => out.push_str(&authority[i + 1..]),
            None => out.push_str(authority),
        }
        rest = &tail[end..];
    }
    out.push_str(rest);
    out
}

fn scrub(info: &mut ExtensionsInfo) {
    for ext in &mut info.extensions {
        ext.path = scrub_credentials(&ext.path);
        ext.source = scrub_credentials(&ext.source);
    }
    for PackageInfo { source, .. } in &mut info.packages {
        *source = scrub_credentials(source);
    }
    for issue in info.errors.iter_mut().chain(info.warnings.iter_mut()) {
        issue.path = scrub_credentials(&issue.path);
        issue.message = scrub_credentials(&issue.message);
    }
}

/// Ask the runner. A failed discovery gives an answer with the error text.
async fn discover(
    st: &AppState,
    workspace: WorkspaceId,
    cwd: String,
) -> ApiResult<Json<ExtensionsInfo>> {
    match st.runner.extensions(workspace, cwd).await {
        Ok(mut info) => {
            scrub(&mut info);
            Ok(Json(info))
        }
        Err(RunnerError::Rejected { code, .. }) if code == "unsupported" => Err(ApiErr::new(
            axum::http::StatusCode::NOT_IMPLEMENTED,
            "runner_outdated",
            "the workspace container is too old for this feature: recreate the workspace container",
        )),
        Err(RunnerError::Rejected { code, message }) if code == "extensions_failed" => {
            Ok(Json(ExtensionsInfo {
                errors: vec![ExtensionIssue {
                    path: String::new(),
                    message: scrub_credentials(&message),
                }],
                ..ExtensionsInfo::default()
            }))
        }
        Err(other) => Err(other.into()),
    }
}

pub async fn list(
    State(st): State<AppState>,
    Auth(user): Auth,
    Path(ws): Path<WorkspaceId>,
    Query(q): Query<ListQuery>,
) -> ApiResult<Json<ExtensionsInfo>> {
    let ws_id = ws.to_string();
    st.authorize(&user, &ws_id, Action::View).await?;
    let cwd = match q.project {
        Some(project) => {
            let (project, _) = st
                .project_access(&user, &project.to_string(), Action::View, false)
                .await?;
            // A project of another workspace does not exist for this workspace.
            if project.workspace_id != ws_id {
                return Err(ApiErr::not_found("project"));
            }
            project.path
        }
        None => st.ws_root.clone(),
    };
    discover(&st, ws, cwd).await
}

pub async fn global_list(
    State(st): State<AppState>,
    Auth(user): Auth,
    Query(q): Query<GlobalQuery>,
) -> ApiResult<Json<ExtensionsInfo>> {
    if !st
        .db
        .can(&user.user_id, Action::EditGlobalConfig, None)
        .await?
    {
        return Err(ApiErr::forbidden(
            "only instance admins can use the global config",
        ));
    }
    let ws = q
        .workspace
        .ok_or_else(|| ApiErr::bad_request("the query needs `workspace`"))?;
    match st.db.get_workspace(&ws.to_string()).await? {
        Some(w) if w.archived_at.is_none() => {}
        _ => return Err(ApiErr::not_found("workspace")),
    }
    discover(&st, ws, st.ws_root.clone()).await
}

#[cfg(test)]
mod tests {
    use super::scrub_credentials;

    #[test]
    fn credentials_leave_urls() {
        assert_eq!(
            scrub_credentials("git:https://user:tok@github.com/a/b.git@v1"),
            "git:https://github.com/a/b.git@v1"
        );
        assert_eq!(scrub_credentials("https://tok@host/x"), "https://host/x");
        // An `@` after the host is not a credential.
        assert_eq!(scrub_credentials("https://host/a@b"), "https://host/a@b");
        assert_eq!(
            scrub_credentials("npm:@scope/pkg@1.0.0"),
            "npm:@scope/pkg@1.0.0"
        );
        assert_eq!(scrub_credentials("/ws/local"), "/ws/local");
        // A URL inside a longer text, and two URLs.
        assert_eq!(
            scrub_credentials(
                "cannot clone 'https://u:tok@github.com/a/b.git' or (ssh://k@host/x) ok"
            ),
            "cannot clone 'https://github.com/a/b.git' or (ssh://host/x) ok"
        );
        assert_eq!(
            scrub_credentials("git@github.com:a/b.git"),
            "git@github.com:a/b.git"
        );
    }
}
