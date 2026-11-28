//! Static files of the web app (WI-017, design section 13.3).
//!
//! The server serves a directory that the web build made. The directory has `index.html`, a JS
//! glue file, a `.wasm` file and maybe fonts. All URLs in the files are relative to `/`.
//!
//! Rules:
//! - `[web] dir` is optional. Without it, `/` answers a short 404 page. With it, the directory
//!   must exist and must have `index.html`. Else [`prepare`] fails and the server does not start.
//! - `/api` and `/api/...` never reach this module. An unknown API path stays a JSON 404.
//! - `index.html` needs a session. A browser page load without a session goes to the login (the
//!   redirect of `auth::authenticate`). The same rule applies to the fall back below.
//! - The other files are public: they are app code and have no user data. Do not put secrets in
//!   the directory.
//! - An unknown path that is not a file gets `index.html` if the request asks for `text/html`
//!   (single page app routes). Other requests get a 404.
//! - Cache: all files get `Cache-Control: no-cache`. The client may keep a copy but must ask
//!   the server each time. The file names of the build are not hashed. The answer has
//!   `Last-Modified`, so an unchanged file is a short 304. A `.br` or `.gz` file next to a file
//!   is served when the client accepts that encoding.
//! - The directory is trusted deployment content. The server follows symbolic links inside it.

use std::path::PathBuf;

use axum::Router;
use axum::extract::{Request, State};
use axum::http::{HeaderMap, HeaderValue, Method, StatusCode, header};
use axum::middleware;
use axum::response::{Html, IntoResponse, Response};
use serde::Deserialize;
use tower::ServiceExt;
use tower_http::services::{ServeDir, ServeFile};

use crate::auth::{self, AuthService};

/// The `[web]` config section.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WebConfig {
    /// The directory with the web build. It must have `index.html`. Without it the server
    /// does not serve the web app.
    #[serde(default)]
    pub dir: Option<PathBuf>,
}

/// An error in the web config.
#[derive(Debug, thiserror::Error)]
pub enum WebError {
    #[error("web.dir {0} is not a directory")]
    NotADirectory(PathBuf),
    #[error("web.dir {0} has no index.html")]
    NoIndex(PathBuf),
}

/// The checked web settings.
#[derive(Debug, Clone)]
pub struct Web {
    dir: Option<PathBuf>,
}

/// Check the config. A configured directory must exist and must have `index.html`.
pub fn prepare(config: &WebConfig) -> Result<Web, WebError> {
    if let Some(dir) = &config.dir {
        if !dir.is_dir() {
            return Err(WebError::NotADirectory(dir.clone()));
        }
        if !dir.join("index.html").is_file() {
            return Err(WebError::NoIndex(dir.clone()));
        }
    }
    Ok(Web {
        dir: config.dir.clone(),
    })
}

/// True for `/api` and for all paths below `/api/`.
fn is_api_path(path: &str) -> bool {
    path == "/api" || path.starts_with("/api/")
}

/// The router for all paths that no other route handles. Use it as the fall back of the app.
pub fn router(web: Web, auth: AuthService) -> Router {
    match web.dir {
        None => Router::new().fallback(not_installed),
        Some(dir) => {
            let index_file = ServeFile::new(dir.join("index.html"))
                .precompressed_br()
                .precompressed_gzip();
            // The index route has the auth layer. The fall back and the paths `/` and
            // `/index.html` use it.
            let index = Router::new()
                .fallback_service(index_file)
                .layer(middleware::from_fn_with_state(auth, auth::authenticate));
            let files = ServeDir::new(&dir)
                .append_index_html_on_directories(false)
                .precompressed_br()
                .precompressed_gzip();
            let state = Installed { index, files };
            Router::new().fallback(serve).with_state(state)
        }
    }
}

#[derive(Clone)]
struct Installed {
    index: Router,
    files: ServeDir,
}

/// The answer when no web directory is configured.
async fn not_installed(req: Request) -> Response {
    if is_api_path(req.uri().path()) {
        return StatusCode::NOT_FOUND.into_response();
    }
    (
        StatusCode::NOT_FOUND,
        [(header::CACHE_CONTROL, "no-store")],
        Html(
            "<!doctype html><html lang=\"en\"><head><meta charset=\"utf-8\">\
             <title>Perry</title></head><body><h1>Perry</h1>\
             <p>The web app is not installed on this server.</p>\
             <p>Set <code>[web] dir</code> in the server config.</p></body></html>",
        ),
    )
        .into_response()
}

/// True if the `Accept` header asks for `text/html` with a quality above 0.
fn accepts_html(headers: &HeaderMap) -> bool {
    headers
        .get_all(header::ACCEPT)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(','))
        .any(|range| {
            let mut parts = range.split(';');
            if !parts
                .next()
                .unwrap_or("")
                .trim()
                .eq_ignore_ascii_case("text/html")
            {
                return false;
            }
            parts
                .filter_map(|p| p.trim().split_once('='))
                .find(|(k, _)| k.trim().eq_ignore_ascii_case("q"))
                .is_none_or(|(_, q)| q.trim().parse::<f32>().is_ok_and(|q| q > 0.0))
        })
}

fn mark(mut response: Response) -> Response {
    let headers = response.headers_mut();
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-cache"));
    headers.append(header::VARY, HeaderValue::from_static("Accept-Encoding"));
    response
}

async fn serve(State(state): State<Installed>, req: Request) -> Response {
    let path = req.uri().path().to_owned();
    if is_api_path(&path) {
        return StatusCode::NOT_FOUND.into_response();
    }
    if !matches!(*req.method(), Method::GET | Method::HEAD) {
        return (StatusCode::METHOD_NOT_ALLOWED, [(header::ALLOW, "GET, HEAD")]).into_response();
    }
    let wants_html = accepts_html(req.headers());
    let (parts, body) = req.into_parts();
    let rebuild = |parts: &axum::http::request::Parts| {
        let mut r = Request::new(axum::body::Body::empty());
        *r.method_mut() = parts.method.clone();
        *r.uri_mut() = parts.uri.clone();
        *r.headers_mut() = parts.headers.clone();
        r
    };
    drop(body);
    let index = |state: &Installed, parts: &axum::http::request::Parts| {
        let index = state.index.clone();
        let req = rebuild(parts);
        async move { mark(index.oneshot(req).await.into_response()) }
    };
    if path == "/" || path == "/index.html" {
        return index(&state, &parts).await;
    }
    let found = state.files.clone().oneshot(rebuild(&parts)).await;
    let response = match found {
        Ok(r) => r.map(axum::body::Body::new),
        Err(never) => match never {},
    };
    if response.status() == StatusCode::NOT_FOUND {
        if wants_html {
            return index(&state, &parts).await;
        }
        return response;
    }
    mark(response)
}
