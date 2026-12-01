//! CORS for the API (hosted client, design-v7 section 7).
//!
//! A trusted origin (`[web] trusted_client_origins` and the origin of `base_url`) may call
//! `/api/v1/...` from a browser. The server echoes the origin, and it never sets
//! `Access-Control-Allow-Credentials`, so no cookie crosses origins. `GET /api/v1/version`
//! answers any origin, so that a client can find out if a URL is a Perry server.

use axum::extract::{Request, State};
use axum::http::{HeaderMap, HeaderValue, Method, StatusCode, header};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};

use super::service::AuthService;

/// The path of the version route.
const VERSION_PATH: &str = "/api/v1/version";
const ALLOW_METHODS: &str = "GET, POST, PUT, PATCH, DELETE, OPTIONS";
const ALLOW_HEADERS: &str = "Authorization, Content-Type, If-Match, If-None-Match";
const MAX_AGE: &str = "600";

/// True for `/api/v1` and the paths below it.
fn is_v1_path(path: &str) -> bool {
    path == "/api/v1" || path.starts_with("/api/v1/")
}

/// The CORS layer. Use it with `from_fn_with_state(service, cors)`. It must be outside the
/// auth layers, so that a preflight request needs no credentials and an error answer has
/// the CORS headers.
pub async fn cors(State(svc): State<AuthService>, req: Request, next: Next) -> Response {
    if !is_v1_path(req.uri().path()) {
        return next.run(req).await;
    }
    let public = req.uri().path() == VERSION_PATH;
    let origin = origin_of(req.headers());
    let allowed = match &origin {
        // A malformed header: no CORS headers.
        Err(()) => None,
        Ok(None) => None,
        Ok(Some(o)) => {
            let text = o.to_str().unwrap_or_default();
            (public || svc.is_trusted_client_origin(text)).then(|| HeaderValue::clone(o))
        }
    };
    let preflight = req.method() == Method::OPTIONS
        && req
            .headers()
            .contains_key(header::ACCESS_CONTROL_REQUEST_METHOD);
    let mut res = if preflight {
        match &allowed {
            Some(_) => StatusCode::NO_CONTENT.into_response(),
            None => StatusCode::FORBIDDEN.into_response(),
        }
    } else {
        next.run(req).await
    };
    let h = res.headers_mut();
    // The answer depends on the origin, also when there is no CORS header.
    h.append(header::VARY, HeaderValue::from_static("Origin"));
    if let Some(origin) = allowed {
        h.insert(header::ACCESS_CONTROL_ALLOW_ORIGIN, origin);
        if preflight {
            h.insert(
                header::ACCESS_CONTROL_ALLOW_METHODS,
                HeaderValue::from_static(ALLOW_METHODS),
            );
            h.insert(
                header::ACCESS_CONTROL_ALLOW_HEADERS,
                HeaderValue::from_static(ALLOW_HEADERS),
            );
            h.insert(
                header::ACCESS_CONTROL_MAX_AGE,
                HeaderValue::from_static(MAX_AGE),
            );
            h.append(
                header::VARY,
                HeaderValue::from_static(
                    "Access-Control-Request-Method, Access-Control-Request-Headers",
                ),
            );
        } else if !public {
            h.insert(
                header::ACCESS_CONTROL_EXPOSE_HEADERS,
                HeaderValue::from_static("ETag"),
            );
        }
    }
    res
}

/// The `Origin` header: `Ok(None)` when it is missing, `Err` when it is not valid.
fn origin_of(headers: &HeaderMap) -> Result<Option<&HeaderValue>, ()> {
    let mut all = headers.get_all(header::ORIGIN).iter();
    let first = all.next();
    if all.next().is_some() {
        return Err(());
    }
    match first {
        None => Ok(None),
        Some(v) if v.to_str().is_ok() => Ok(Some(v)),
        Some(_) => Err(()),
    }
}
