//! Extractors that return the API error body for a bad request.

use axum::extract::{FromRequest, FromRequestParts, Request};
use axum::http::request::Parts;
use serde::de::DeserializeOwned;

use super::error::ApiErr;
use crate::identity::AuthenticatedUser;

/// The user that the auth layer identified. Returns 401 when there is none.
#[derive(Debug, Clone)]
pub struct Auth(pub AuthenticatedUser);

impl<S: Send + Sync> FromRequestParts<S> for Auth {
    type Rejection = ApiErr;

    async fn from_request_parts(parts: &mut Parts, _: &S) -> Result<Self, ApiErr> {
        parts
            .extensions
            .get::<AuthenticatedUser>()
            .cloned()
            .map(Auth)
            .ok_or_else(ApiErr::unauthorized)
    }
}

/// JSON request body. A bad body gives a 400 with the API error body.
pub struct Body<T>(pub T);

impl<S: Send + Sync, T: DeserializeOwned> FromRequest<S> for Body<T> {
    type Rejection = ApiErr;

    async fn from_request(req: Request, state: &S) -> Result<Self, ApiErr> {
        match axum::Json::<T>::from_request(req, state).await {
            Ok(axum::Json(value)) => Ok(Body(value)),
            Err(rejection) => Err(ApiErr::bad_request(rejection.body_text())),
        }
    }
}

/// Query string. A bad query gives a 400 with the API error body.
pub struct Query<T>(pub T);

impl<S: Send + Sync, T: DeserializeOwned> FromRequestParts<S> for Query<T> {
    type Rejection = ApiErr;

    async fn from_request_parts(parts: &mut Parts, state: &S) -> Result<Self, ApiErr> {
        match axum::extract::Query::<T>::from_request_parts(parts, state).await {
            Ok(axum::extract::Query(value)) => Ok(Query(value)),
            Err(rejection) => Err(ApiErr::bad_request(rejection.body_text())),
        }
    }
}

/// Path parameters. A bad ID gives a 400 with the API error body.
pub struct Path<T>(pub T);

impl<S: Send + Sync, T: DeserializeOwned + Send> FromRequestParts<S> for Path<T> {
    type Rejection = ApiErr;

    async fn from_request_parts(parts: &mut Parts, state: &S) -> Result<Self, ApiErr> {
        match axum::extract::Path::<T>::from_request_parts(parts, state).await {
            Ok(axum::extract::Path(value)) => Ok(Path(value)),
            Err(rejection) => Err(ApiErr::bad_request(rejection.body_text())),
        }
    }
}

/// The `If-Match` header as a revision number. A missing header gives `None` (no condition).
/// A value that is not a decimal integer (quotes are allowed) gives a 400.
pub fn if_match(headers: &axum::http::HeaderMap) -> Result<Option<i64>, ApiErr> {
    let Some(value) = headers.get(axum::http::header::IF_MATCH) else {
        return Ok(None);
    };
    let text = value
        .to_str()
        .map_err(|_| ApiErr::bad_request("If-Match is not a revision"))?
        .trim()
        .trim_matches('"');
    text.parse::<u32>()
        .map(i64::from)
        .map(Some)
        .map_err(|_| ApiErr::bad_request("If-Match must be a revision number"))
}

/// Whether the request has `If-None-Match: *` (create only).
pub fn if_none_match_any(headers: &axum::http::HeaderMap) -> bool {
    headers
        .get(axum::http::header::IF_NONE_MATCH)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v.trim() == "*")
}
