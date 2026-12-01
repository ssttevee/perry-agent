//! The `/api/v1/auth/*` routes and `/api/v1/me`.

use axum::extract::{Query, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Extension, Json, Router, middleware};
use perry_protocol::rest::{
    ClientKind, Empty, LoginQuery, MeResponse, TokenRequest, TokenResponse,
};
use serde::Deserialize;

use super::cookie::{self, BINDER_PATH, binder_cookie_name};
use super::error::AuthError;
use super::middleware::{AuthSession, authenticate};
use super::redirect::{self, MAX_PARAM_LEN};
use super::service::AuthService;
use super::state::{DesktopCode, PendingLogin, Target};
use super::token::hash_secret;
use crate::db::{TokenKind, User};
use crate::identity::AuthenticatedUser;

/// The longest token name that the server stores.
const MAX_TOKEN_NAME: usize = 100;

/// Build the router for `/api/v1/auth/*` and `/api/v1/me`.
///
/// `login`, `callback` and `token` are public. `logout` and `me` need a valid credential.
pub fn router(service: AuthService) -> Router {
    let protected = Router::new()
        .route("/api/v1/auth/logout", post(logout))
        .route("/api/v1/me", get(me))
        .route_layer(middleware::from_fn_with_state(
            service.clone(),
            authenticate,
        ));
    Router::new()
        .route("/api/v1/auth/login", get(login))
        .route("/api/v1/auth/callback", get(callback))
        .route("/api/v1/auth/token", post(exchange_token))
        .merge(protected)
        .with_state(service)
}

/// The query of the callback. The protocol type needs `code`, but an error answer has none.
#[derive(Debug, Deserialize)]
struct CallbackParams {
    code: Option<String>,
    state: Option<String>,
    error: Option<String>,
}

fn found(location: &str, cookies: Vec<HeaderValue>) -> Result<Response, AuthError> {
    let location = HeaderValue::from_str(location)
        .map_err(|_| AuthError::Internal("redirect target is not a valid header".into()))?;
    let mut res = (
        StatusCode::FOUND,
        [
            (header::LOCATION, location),
            (header::CACHE_CONTROL, HeaderValue::from_static("no-store")),
        ],
    )
        .into_response();
    for c in cookies {
        res.headers_mut().append(header::SET_COOKIE, c);
    }
    Ok(res)
}

/// `GET /auth/login?client=web|desktop&redirect=…&state=…`
async fn login(
    State(svc): State<AuthService>,
    Query(q): Query<LoginQuery>,
) -> Result<Response, AuthError> {
    let oidc = svc.oidc()?;
    let target = match q.client {
        ClientKind::Web => {
            let return_to = match q.redirect.as_deref() {
                None | Some("") => "/".to_owned(),
                Some(r) => redirect::web_return_path(r).ok_or_else(|| {
                    AuthError::BadRequest("redirect must be a path on this server".into())
                })?,
            };
            Target::Web { return_to }
        }
        ClientKind::Desktop => {
            let redirect = q
                .redirect
                .as_deref()
                .and_then(redirect::desktop_redirect)
                .ok_or_else(|| {
                    AuthError::BadRequest(
                        "redirect must be http://127.0.0.1:<port>/... or http://localhost:<port>/...".into(),
                    )
                })?;
            let client_state = q
                .state
                .filter(|s| !s.is_empty() && s.len() <= MAX_PARAM_LEN)
                .ok_or_else(|| {
                    AuthError::BadRequest("state is required for the desktop client".into())
                })?;
            Target::Desktop {
                redirect,
                client_state,
                code_challenge: None,
            }
        }
        ClientKind::Hosted => {
            let redirect = q
                .redirect
                .as_deref()
                .and_then(|r| redirect::hosted_redirect(r, |o| svc.is_trusted_client_origin(o)))
                .ok_or_else(|| {
                    AuthError::BadRequest(
                        "redirect must be an https URL on a trusted client origin".into(),
                    )
                })?;
            let client_state = q
                .state
                .filter(|s| !s.is_empty() && s.len() <= MAX_PARAM_LEN)
                .ok_or_else(|| {
                    AuthError::BadRequest("state is required for the hosted client".into())
                })?;
            let code_challenge = q
                .code_challenge
                .filter(|c| redirect::is_valid_challenge(c))
                .ok_or_else(|| {
                    AuthError::BadRequest(
                        "code_challenge (PKCE S256, 43 base64url characters) is required".into(),
                    )
                })?;
            Target::Desktop {
                redirect,
                client_state,
                code_challenge: Some(code_challenge),
            }
        }
    };
    let start = oidc.start();
    let binder = AuthService::new_secret();
    svc.pending().insert(
        start.state.secret().as_bytes().to_vec(),
        PendingLogin {
            verifier: start.verifier,
            nonce: start.nonce,
            binder: binder.clone(),
            target,
        },
        svc.login_ttl(),
    )?;
    let cookie = cookie::set(
        &binder_cookie_name(start.state.secret()),
        &binder,
        BINDER_PATH,
        svc.login_ttl().as_secs(),
        svc.cookie_secure(),
    );
    found(start.url.as_str(), vec![cookie])
}

/// `GET /auth/callback`
async fn callback(
    State(svc): State<AuthService>,
    headers: HeaderMap,
    Query(q): Query<CallbackParams>,
) -> Result<Response, AuthError> {
    let oidc = svc.oidc()?;
    let state = q
        .state
        .ok_or_else(|| AuthError::BadRequest("state is missing".into()))?;
    // The entry is removed here. A second callback with the same state fails.
    let pending = svc
        .pending()
        .take(state.as_bytes())
        .ok_or_else(|| AuthError::BadRequest("the sign-in is unknown or expired".into()))?;
    let binder_name = binder_cookie_name(&state);
    let binder = cookie::get(&headers, &binder_name).unwrap_or_default();
    if !AuthService::secrets_equal(&binder, &pending.binder) {
        return Err(AuthError::BadRequest(
            "the sign-in did not start in this browser".into(),
        ));
    }
    if let Some(error) = q.error {
        tracing::info!(%error, "the OIDC provider returned an error");
        return Err(AuthError::Unauthorized("the sign-in was denied"));
    }
    let code = q
        .code
        .ok_or_else(|| AuthError::BadRequest("code is missing".into()))?;

    let login = oidc
        .complete(code, pending.verifier, &pending.nonce)
        .await?;
    let user = svc.upsert_user(login).await?;
    let clear_binder = cookie::clear(&binder_name, BINDER_PATH, svc.cookie_secure());

    match pending.target {
        Target::Web { return_to } => {
            let (raw, _) = svc
                .issue_token(
                    &user.id,
                    TokenKind::WebSession,
                    None,
                    svc.ttl_for(TokenKind::WebSession),
                )
                .await?;
            let session = cookie::set(
                svc.cookie_name(),
                &raw,
                "/",
                svc.session_ttl_secs(),
                svc.cookie_secure(),
            );
            found(&return_to, vec![session, clear_binder])
        }
        Target::Desktop {
            redirect,
            client_state,
            code_challenge,
        } => {
            let code = AuthService::new_secret();
            svc.codes().insert(
                hash_secret(&code),
                DesktopCode {
                    user_id: user.id,
                    code_challenge,
                },
                svc.code_ttl(),
            )?;
            let url = redirect::with_code(redirect, &code, &client_state);
            found(url.as_str(), vec![clear_binder])
        }
    }
}

/// `POST /auth/token`: exchange a one-time desktop code for a bearer token.
async fn exchange_token(
    State(svc): State<AuthService>,
    Json(req): Json<TokenRequest>,
) -> Result<Response, AuthError> {
    let bad_code = || AuthError::BadRequest("the code is unknown or expired".into());
    // The entry is removed here. A second exchange with the same code fails.
    let entry = svc
        .codes()
        .take(&hash_secret(&req.code))
        .ok_or_else(bad_code)?;
    // A hosted client code needs the PKCE verifier. The code is already used up here, so a
    // wrong verifier cannot be guessed again.
    if let Some(challenge) = &entry.code_challenge {
        let ok = req.code_verifier.as_deref().is_some_and(|v| {
            redirect::is_valid_verifier(v)
                && AuthService::secrets_equal(&redirect::challenge_of(v), challenge)
        });
        if !ok {
            return Err(AuthError::BadRequest(
                "the code_verifier is missing or does not match".into(),
            ));
        }
    }
    let user = svc
        .db()
        .get_user(&entry.user_id)
        .await?
        .ok_or_else(bad_code)?;
    let name = req
        .name
        .map(|n| n.chars().take(MAX_TOKEN_NAME).collect::<String>())
        .filter(|n| !n.is_empty());
    let (raw, row) = svc
        .issue_token(
            &user.id,
            TokenKind::Desktop,
            name,
            svc.ttl_for(TokenKind::Desktop),
        )
        .await?;
    let body = TokenResponse {
        token: raw,
        expires_at: row.expires_at,
        user: protocol_user(&user)?,
    };
    Ok(([(header::CACHE_CONTROL, "no-store")], Json(body)).into_response())
}

/// `POST /auth/logout`: delete the token of the request and clear the cookie.
async fn logout(
    State(svc): State<AuthService>,
    Extension(session): Extension<AuthSession>,
) -> Result<Response, AuthError> {
    if let Some(id) = &session.token_id {
        svc.revoke_token(id).await?;
    }
    let clear = cookie::clear(svc.cookie_name(), "/", svc.cookie_secure());
    Ok(([(header::SET_COOKIE, clear)], Json(Empty {})).into_response())
}

/// `GET /me`
async fn me(
    State(svc): State<AuthService>,
    Extension(who): Extension<AuthenticatedUser>,
) -> Result<Json<MeResponse>, AuthError> {
    let user = svc
        .db()
        .get_user(&who.user_id)
        .await?
        .ok_or(AuthError::Unauthorized("the user does not exist"))?;
    Ok(Json(MeResponse {
        user: protocol_user(&user)?,
    }))
}

/// Map a stored user to the protocol type.
pub fn protocol_user(user: &User) -> Result<perry_protocol::User, AuthError> {
    let id = user
        .id
        .parse()
        .map_err(|e| AuthError::Internal(format!("user id: {e}")))?;
    Ok(perry_protocol::User {
        id,
        email: user.email.clone(),
        display_name: user.display_name.clone(),
        is_admin: user.is_admin,
        created_at: user.created_at.clone(),
        last_seen_at: Some(user.last_seen_at.clone()),
    })
}
