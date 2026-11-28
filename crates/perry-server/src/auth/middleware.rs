//! The auth middleware: it identifies the request and sets [`AuthenticatedUser`].

use axum::extract::{Request, State};
use axum::http::{HeaderMap, Method, header};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};

use super::cookie;
use super::error::AuthError;
use super::service::AuthService;
use crate::db::TokenKind;
use crate::identity::{AuthMethod, AuthenticatedUser};

/// The dev header (design section 6.3).
pub const DEV_USER_HEADER: &str = "x-perry-dev-user";

/// Extra data about how the request was authenticated. The middleware puts it into the
/// request extensions next to [`AuthenticatedUser`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AuthSession {
    /// The `api_tokens.id` of the token. It is `None` for the dev header.
    pub token_id: Option<String>,
}

/// Authenticate a request. Use it with `axum::middleware::from_fn_with_state(service, authenticate)`.
///
/// On success it adds [`AuthenticatedUser`] and [`AuthSession`] to the request extensions.
/// On failure it answers with the protocol error body and does not call the inner service.
pub async fn authenticate(
    State(service): State<AuthService>,
    mut req: Request,
    next: Next,
) -> Response {
    match identify(&service, req.method(), req.headers()).await {
        Ok((user, session)) => {
            req.extensions_mut().insert(user);
            req.extensions_mut().insert(session);
            next.run(req).await
        }
        Err(e) => e.into_response(),
    }
}

async fn identify(
    service: &AuthService,
    method: &Method,
    headers: &HeaderMap,
) -> Result<(AuthenticatedUser, AuthSession), AuthError> {
    // 1. The dev header, in dev mode only.
    if service.is_dev()
        && let Some(value) = headers.get(DEV_USER_HEADER)
    {
        let name = value
            .to_str()
            .map_err(|_| AuthError::Unauthorized("the dev user name is not valid"))?;
        let user = service.dev_user(name).await?;
        return Ok((user, AuthSession { token_id: None }));
    }
    // 2. A bearer token. A bad header is an error. There is no fall back to the cookie.
    if let Some(value) = headers.get(header::AUTHORIZATION) {
        let raw = value
            .to_str()
            .ok()
            .and_then(|v| v.strip_prefix("Bearer "))
            .map(str::trim)
            .filter(|t| !t.is_empty())
            .ok_or(AuthError::Unauthorized(
                "the Authorization header is not a bearer token",
            ))?;
        let (user, token) = service
            .validate_token(raw, &[TokenKind::Desktop, TokenKind::Cli])
            .await?;
        return Ok((
            AuthenticatedUser {
                user_id: user.id,
                is_admin: user.is_admin,
                method: AuthMethod::Bearer,
            },
            AuthSession {
                token_id: Some(token.id),
            },
        ));
    }
    // 3. The session cookie. It needs the origin check.
    if let Some(raw) = cookie::get(headers, service.cookie_name()) {
        service.check_origin(method, headers)?;
        let (user, token) = service
            .validate_token(&raw, &[TokenKind::WebSession])
            .await?;
        return Ok((
            AuthenticatedUser {
                user_id: user.id,
                is_admin: user.is_admin,
                method: AuthMethod::Cookie,
            },
            AuthSession {
                token_id: Some(token.id),
            },
        ));
    }
    Err(AuthError::Unauthorized("authentication is required"))
}
