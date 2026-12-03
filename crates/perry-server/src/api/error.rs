//! The API error type. Every error response has the body `{code, message}`.

use axum::Json;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use perry_protocol::rest::ApiError;

use super::runner::RunnerError;
use crate::db::DbError;

/// An error that a handler returns.
#[derive(Debug)]
pub struct ApiErr {
    pub status: StatusCode,
    pub code: &'static str,
    pub message: String,
}

/// Result type of the handlers.
pub type ApiResult<T> = Result<T, ApiErr>;

impl ApiErr {
    pub fn new(status: StatusCode, code: &'static str, message: impl Into<String>) -> Self {
        Self {
            status,
            code,
            message: message.into(),
        }
    }

    pub fn bad_request(message: impl Into<String>) -> Self {
        Self::new(StatusCode::BAD_REQUEST, "invalid_request", message)
    }

    pub fn unauthorized() -> Self {
        Self::new(
            StatusCode::UNAUTHORIZED,
            "unauthorized",
            "authentication is required",
        )
    }

    pub fn forbidden(message: impl Into<String>) -> Self {
        Self::new(StatusCode::FORBIDDEN, "forbidden", message)
    }

    pub fn not_found(what: &str) -> Self {
        Self::new(
            StatusCode::NOT_FOUND,
            "not_found",
            format!("{what} not found"),
        )
    }

    pub fn conflict(message: impl Into<String>) -> Self {
        Self::new(StatusCode::CONFLICT, "conflict", message)
    }

    pub fn precondition_failed(message: impl Into<String>) -> Self {
        Self::new(
            StatusCode::PRECONDITION_FAILED,
            "precondition_failed",
            message,
        )
    }

    pub fn not_implemented(message: impl Into<String>) -> Self {
        Self::new(StatusCode::NOT_IMPLEMENTED, "not_implemented", message)
    }

    /// An error with a cause that the client must not see. The cause goes to the log.
    pub fn internal(cause: impl std::fmt::Display) -> Self {
        tracing::error!(%cause, "internal error");
        Self::new(
            StatusCode::INTERNAL_SERVER_ERROR,
            "internal",
            "internal error",
        )
    }
}

impl IntoResponse for ApiErr {
    fn into_response(self) -> Response {
        let body = ApiError {
            code: self.code.to_owned(),
            message: self.message,
        };
        (self.status, Json(body)).into_response()
    }
}

impl From<DbError> for ApiErr {
    fn from(err: DbError) -> Self {
        match err {
            DbError::NotFound => Self::not_found("resource"),
            DbError::RevisionMismatch => {
                Self::precondition_failed("changed by someone else; reload and try again")
            }
            DbError::Conflict(message) => Self::conflict(message),
            DbError::InvalidData(message) => Self::bad_request(message),
            other => Self::internal(other),
        }
    }
}

impl From<RunnerError> for ApiErr {
    fn from(err: RunnerError) -> Self {
        match err {
            RunnerError::Unavailable(message) => Self::new(
                StatusCode::SERVICE_UNAVAILABLE,
                "runner_unavailable",
                format!("the workspace container or the executor is not available: {message}"),
            ),
            RunnerError::Timeout => Self::new(
                StatusCode::GATEWAY_TIMEOUT,
                "runner_timeout",
                "the workspace container or the executor did not answer in time",
            ),
            RunnerError::Disconnected => Self::new(
                StatusCode::BAD_GATEWAY,
                "runner_disconnected",
                "the connection to the workspace container or the executor was lost during the request",
            ),
            // The user can fix this: the project has no commit for the base.
            RunnerError::Rejected { code, message } if code == "base_not_commit" => {
                Self::new(StatusCode::CONFLICT, "base_not_commit", message)
            }
            // A restore or a checkout cannot run: the path is used, a branch is gone or in
            // use, or the tree has changes. The user can fix each of these.
            RunnerError::Rejected { code, message }
                if matches!(
                    code.as_str(),
                    "worktree_path_exists"
                        | "base_missing"
                        | "branch_missing"
                        | "dirty_tree"
                        | "branch_in_use"
                ) =>
            {
                let code: &'static str = match code.as_str() {
                    "base_missing" => "base_missing",
                    "branch_missing" => "branch_missing",
                    "dirty_tree" => "dirty_tree",
                    "branch_in_use" => "branch_in_use",
                    _ => "worktree_path_exists",
                };
                Self::new(StatusCode::CONFLICT, code, message)
            }
            RunnerError::Rejected { code, message } => Self::new(
                StatusCode::BAD_GATEWAY,
                "runner_error",
                format!("the workspace container or the executor failed with `{code}`: {message}"),
            ),
        }
    }
}
