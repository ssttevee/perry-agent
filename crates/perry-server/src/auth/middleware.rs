//! The auth middleware: it identifies the request and sets [`AuthenticatedUser`].

use axum::extract::{Request, State};
use axum::http::{HeaderMap, Method, StatusCode, Uri, header};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};

use super::cookie;
use super::error::AuthError;
use super::redirect;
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
/// A browser page load (`GET` or `HEAD` with `Accept: text/html`) without a valid session gets
/// a redirect to the login route instead (`/api/v1/auth/login?client=web&redirect=<path>`).
pub async fn authenticate(
    State(service): State<AuthService>,
    mut req: Request,
    next: Next,
) -> Response {
    let method = req.method().clone();
    let headers = req.headers().clone();
    let uri = req.uri().clone();
    match identify(&service, &method, &headers).await {
        Ok((user, session)) => {
            req.extensions_mut().insert(user);
            req.extensions_mut().insert(session);
            next.run(req).await
        }
        Err(e) => {
            // A browser that has no valid session goes to the sign-in. Other clients get the
            // JSON error.
            if matches!(e, AuthError::Unauthorized(_))
                && service.login_enabled()
                && wants_login_page(&method, &headers)
                && let Some(response) = login_redirect(&uri)
            {
                return response;
            }
            e.into_response()
        }
    }
}

/// The path of the login route.
const LOGIN_PATH: &str = "/api/v1/auth/login";

/// True for a page load of a browser: a `GET` or `HEAD` request that asks for `text/html`
/// with a quality above 0, and has no `Authorization` header and no upgrade. An API client
/// does not ask for HTML (`*/*` and a missing `Accept` do not count).
fn wants_login_page(method: &Method, headers: &HeaderMap) -> bool {
    if !matches!(*method, Method::GET | Method::HEAD)
        || headers.contains_key(header::AUTHORIZATION)
        || headers.contains_key(header::UPGRADE)
    {
        return false;
    }
    headers
        .get_all(header::ACCEPT)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(','))
        .any(|range| {
            let mut parts = range.split(';');
            let media = parts.next().unwrap_or("").trim();
            if !media.eq_ignore_ascii_case("text/html") {
                return false;
            }
            parts
                .filter_map(|p| p.trim().split_once('='))
                .find(|(k, _)| k.trim().eq_ignore_ascii_case("q"))
                .is_none_or(|(_, q)| q.trim().parse::<f32>().is_ok_and(|q| q > 0.0))
        })
}

/// The redirect to the login route. The return path is the path and query of this request,
/// so it is a path on this server. `None` if the path is not an accepted return path.
fn login_redirect(uri: &Uri) -> Option<Response> {
    let back = redirect::web_return_path(uri.path_and_query()?.as_str())?;
    let query = url::form_urlencoded::Serializer::new(String::new())
        .append_pair("client", "web")
        .append_pair("redirect", &back)
        .finish();
    Some(
        (
            StatusCode::FOUND,
            [
                (header::LOCATION, format!("{LOGIN_PATH}?{query}")),
                (header::CACHE_CONTROL, "no-store".to_owned()),
                (header::VARY, "Accept".to_owned()),
            ],
        )
            .into_response(),
    )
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
