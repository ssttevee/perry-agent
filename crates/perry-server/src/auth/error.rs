//! Auth errors and their HTTP form (the protocol `ApiError` body).

use axum::Json;
use axum::http::{HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use perry_protocol::rest::ApiError;

/// An error of the auth module.
#[derive(Debug, thiserror::Error)]
pub enum AuthError {
    /// The server configuration is not valid. Only start-up code sees this.
    #[error("invalid auth configuration: {0}")]
    Config(String),
    /// The OIDC discovery request failed. Only start-up code sees this.
    #[error("OIDC discovery failed: {0}")]
    Discovery(String),
    /// The request has no valid credential.
    #[error("{0}")]
    Unauthorized(&'static str),
    /// The credential is valid but the request is not allowed (CSRF check).
    #[error("{0}")]
    Forbidden(&'static str),
    /// The request is not valid (bad redirect, bad state, bad code).
    #[error("{0}")]
    BadRequest(String),
    /// The route does not exist in this auth mode.
    #[error("{0}")]
    NotFound(&'static str),
    /// Too many logins are in progress.
    #[error("too many sign-ins in progress, try again later")]
    TooManyPending,
    /// The OIDC provider failed or sent a bad answer.
    #[error("{0}")]
    BadGateway(&'static str),
    /// A storage or internal error. The detail goes to the log, not to the client.
    #[error("internal error")]
    Internal(String),
}

impl AuthError {
    fn status_code(&self) -> (StatusCode, &'static str) {
        match self {
            Self::Unauthorized(_) => (StatusCode::UNAUTHORIZED, "unauthorized"),
            Self::Forbidden(_) => (StatusCode::FORBIDDEN, "forbidden"),
            Self::BadRequest(_) => (StatusCode::BAD_REQUEST, "invalid_request"),
            Self::NotFound(_) => (StatusCode::NOT_FOUND, "not_found"),
            Self::TooManyPending => (StatusCode::TOO_MANY_REQUESTS, "too_many_requests"),
            Self::BadGateway(_) => (StatusCode::BAD_GATEWAY, "bad_gateway"),
            Self::Config(_) | Self::Discovery(_) | Self::Internal(_) => {
                (StatusCode::INTERNAL_SERVER_ERROR, "internal")
            }
        }
    }
}

impl From<crate::db::DbError> for AuthError {
    fn from(e: crate::db::DbError) -> Self {
        Self::Internal(e.to_string())
    }
}

impl IntoResponse for AuthError {
    fn into_response(self) -> Response {
        let (status, code) = self.status_code();
        if let Self::Internal(detail) = &self {
            tracing::error!(%detail, "auth internal error");
        }
        let body = ApiError {
            code: code.to_owned(),
            message: self.to_string(),
        };
        let mut res = (status, Json(body)).into_response();
        if status == StatusCode::UNAUTHORIZED {
            res.headers_mut()
                .insert(header::WWW_AUTHENTICATE, HeaderValue::from_static("Bearer"));
        }
        res
    }
}
