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
//! - Cache: a file with a content-hashed name (`<name>.<12 hex digits>.<ext>`, see
//!   `is_hashed_name`) gets `Cache-Control: public, max-age=31536000, immutable`, but only when
//!   the answer is a success or a 304. All other answers get `Cache-Control: no-cache`: the
//!   client may keep a copy but must ask the server each time. All file answers have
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

/// The origin of the official hosted client.
pub const DEFAULT_HOSTED_ORIGIN: &str = "https://ssttevee.github.io";

/// The name of the environment variable that sets or clears `web.dir`.
pub const WEB_DIR_ENV: &str = "PERRY_WEB_DIR";

/// The `[web]` config section.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WebConfig {
    /// The directory with the web build. It must have `index.html`. Without it the server
    /// does not serve the web app.
    #[serde(default)]
    pub dir: Option<PathBuf>,
    /// Serve the web app. The default is true when `dir` is set. `false` gives a headless
    /// server: `dir` is not checked and no file is served.
    #[serde(default)]
    pub enabled: Option<bool>,
    /// Origins of hosted web clients that may sign in to this server and call the API.
    /// An empty list turns the hosted client off. The origin of `base_url` is always trusted.
    #[serde(default = "default_trusted_client_origins")]
    pub trusted_client_origins: Vec<String>,
}

fn default_trusted_client_origins() -> Vec<String> {
    vec![DEFAULT_HOSTED_ORIGIN.to_owned()]
}

impl Default for WebConfig {
    fn default() -> Self {
        Self {
            dir: None,
            enabled: None,
            trusted_client_origins: default_trusted_client_origins(),
        }
    }
}

impl WebConfig {
    /// Apply the value of `PERRY_WEB_DIR`. `None` (not set) changes nothing. An empty value
    /// turns the web client off. Other values replace `dir`.
    pub fn apply_env_dir(&mut self, env: Option<&str>) {
        match env.map(str::trim) {
            None => {}
            Some("") => {
                self.dir = None;
                self.enabled = Some(false);
            }
            Some(dir) => self.dir = Some(PathBuf::from(dir)),
        }
    }

    /// True when the server serves the web client.
    pub fn is_enabled(&self) -> bool {
        self.enabled.unwrap_or(self.dir.is_some()) && self.dir.is_some()
    }
}

/// An error in the web config.
#[derive(Debug, thiserror::Error)]
pub enum WebError {
    #[error("web.dir {0} is not a directory")]
    NotADirectory(PathBuf),
    #[error("web.dir {0} has no index.html")]
    NoIndex(PathBuf),
    #[error("web.enabled is true but web.dir is not set")]
    EnabledWithoutDir,
}

/// The checked web settings.
#[derive(Debug, Clone)]
pub struct Web {
    dir: Option<PathBuf>,
}

impl Web {
    /// True when the server serves the web client.
    pub fn is_enabled(&self) -> bool {
        self.dir.is_some()
    }
}

/// Check the config. A configured directory must exist and must have `index.html`.
/// With `enabled = false` the directory is not checked.
pub fn prepare(config: &WebConfig) -> Result<Web, WebError> {
    if config.enabled == Some(true) && config.dir.is_none() {
        return Err(WebError::EnabledWithoutDir);
    }
    if !config.is_enabled() {
        return Ok(Web { dir: None });
    }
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
pub(crate) fn is_api_path(path: &str) -> bool {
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

/// The cache policy for files with a content hash in the name.
const IMMUTABLE: &str = "public, max-age=31536000, immutable";

/// True if the last segment of the path is `<name>.<12 lowercase hex digits>.<extension>`.
/// `ui/web/build-web.sh` writes such names. The name changes when the content changes, so a
/// client can keep the file for ever.
fn is_hashed_name(raw_path: &str) -> bool {
    let decoded = percent_encoding::percent_decode_str(raw_path).decode_utf8_lossy();
    let Some(last) = decoded.rsplit(['/', '\\']).next() else {
        return false;
    };
    let parts: Vec<&str> = last.split('.').collect();
    let [.., stem, hash, ext] = parts.as_slice() else {
        return false;
    };
    !stem.is_empty()
        && !ext.is_empty()
        && ext.bytes().all(|b| b.is_ascii_alphanumeric())
        && hash.len() == 12
        && hash.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
}

fn mark(response: Response) -> Response {
    mark_with(response, "no-cache")
}

fn mark_with(mut response: Response, cache_control: &'static str) -> Response {
    let headers = response.headers_mut();
    headers.insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static(cache_control),
    );
    headers.append(header::VARY, HeaderValue::from_static("Accept-Encoding"));
    response
}

/// What a request path means after the percent-decoding and the cleaning of the segments.
enum Target {
    /// `/` or `index.html`: the app page. It needs a session.
    Index,
    /// The precompressed copies of `index.html`: not served as files.
    Hidden,
    /// Under `/api`, or with `..` in it: never a file.
    Refused,
    /// Anything else: look for a file.
    File,
}

/// Decode the path like the file service does, then classify it. The file service decodes
/// the path itself. So the checks must work on the decoded segments, not on the raw path.
fn classify(raw_path: &str) -> Target {
    let decoded = percent_encoding::percent_decode_str(raw_path).decode_utf8_lossy();
    let segments: Vec<&str> = decoded
        .split(['/', '\\'])
        .filter(|s| !s.is_empty() && *s != ".")
        .collect();
    if segments.contains(&"..") || segments.iter().any(|s| s.contains('\0')) {
        return Target::Refused;
    }
    match segments.as_slice() {
        [] => Target::Index,
        [first, ..] if *first == "api" => Target::Refused,
        [one] => {
            let one = one.to_ascii_lowercase();
            if one == "index.html" {
                Target::Index
            } else if one == "index.html.br" || one == "index.html.gz" {
                Target::Hidden
            } else {
                Target::File
            }
        }
        _ => Target::File,
    }
}

/// A 404 with a body type, so that the JSON error layer keeps it. The answer depends on the
/// `Accept` header (the fall back), so it has `Vary: Accept`.
fn not_found() -> Response {
    (
        StatusCode::NOT_FOUND,
        [
            (header::CONTENT_TYPE, "text/plain; charset=utf-8"),
            (header::CACHE_CONTROL, "no-cache"),
            (header::VARY, "Accept"),
        ],
        "not found",
    )
        .into_response()
}

fn copy_request(parts: &axum::http::request::Parts) -> Request {
    let mut r = Request::new(axum::body::Body::empty());
    *r.method_mut() = parts.method.clone();
    *r.uri_mut() = parts.uri.clone();
    *r.headers_mut() = parts.headers.clone();
    r
}

async fn serve(State(state): State<Installed>, req: Request) -> Response {
    if is_api_path(req.uri().path()) {
        return StatusCode::NOT_FOUND.into_response();
    }
    if !matches!(*req.method(), Method::GET | Method::HEAD) {
        return (
            StatusCode::METHOD_NOT_ALLOWED,
            [(header::ALLOW, "GET, HEAD")],
        )
            .into_response();
    }
    let target = classify(req.uri().path());
    let wants_html = accepts_html(req.headers());
    let (parts, _body) = req.into_parts();
    let index = || async {
        let mut response = mark(
            state
                .index
                .clone()
                .oneshot(copy_request(&parts))
                .await
                .into_response(),
        );
        // The same URL can give the page or a 404, by `Accept`.
        response
            .headers_mut()
            .append(header::VARY, HeaderValue::from_static("Accept"));
        response
    };
    match target {
        Target::Index => return index().await,
        Target::Refused | Target::Hidden => {
            return if wants_html && matches!(target, Target::Hidden) {
                index().await
            } else {
                not_found()
            };
        }
        Target::File => {}
    }
    let hashed = is_hashed_name(parts.uri.path());
    let found = state.files.clone().oneshot(copy_request(&parts)).await;
    let response = match found {
        Ok(r) => r.map(axum::body::Body::new),
        Err(never) => match never {},
    };
    if response.status() == StatusCode::NOT_FOUND {
        return if wants_html {
            index().await
        } else {
            not_found()
        };
    }
    // Only a file that the service found gets the long life. Errors (416) stay `no-cache`.
    let ok = response.status().is_success() || response.status() == StatusCode::NOT_MODIFIED;
    if hashed && ok {
        mark_with(response, IMMUTABLE)
    } else {
        mark(response)
    }
}

#[cfg(test)]
mod tests {
    use axum::body::Body;
    use axum::http::Request;

    use super::*;
    use crate::auth::{AuthConfig, AuthMode};
    use crate::db::{Db, SecretsKey};

    async fn dev_auth() -> AuthService {
        let db = Db::open_memory(SecretsKey::from_slice(&[7u8; 32]).unwrap())
            .await
            .unwrap();
        db.migrate().await.unwrap();
        AuthService::new(
            AuthConfig {
                mode: AuthMode::Dev,
                ..AuthConfig::default()
            },
            "http://127.0.0.1:8080",
            db,
        )
        .await
        .unwrap()
    }

    fn site() -> tempfile::TempDir {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path();
        std::fs::write(p.join("index.html"), "<html>perry app</html>").unwrap();
        std::fs::write(p.join("perry.js"), "export {}").unwrap();
        std::fs::write(p.join("perry_bg.wasm"), b"\0asm\x01\0\0\0").unwrap();
        std::fs::write(p.join("font.woff2"), b"wOF2").unwrap();
        std::fs::write(p.join("big.js"), "plain").unwrap();
        std::fs::write(p.join("big.js.br"), "brotli").unwrap();
        std::fs::write(p.join("app.0123456789ab.js"), "0123456789").unwrap();
        std::fs::write(p.join("app.0123456789ab.js.br"), "brotli").unwrap();
        std::fs::write(p.join("up.0123456789AB.js"), "upper").unwrap();
        std::fs::write(p.join("app.0123456789.js"), "short").unwrap();
        std::fs::create_dir(p.join("sub")).unwrap();
        std::fs::write(p.join("sub/a.txt"), "a").unwrap();
        dir
    }

    /// The app router: a fake API route, then the web router as the fall back.
    async fn app(dir: Option<&std::path::Path>) -> Router {
        let web = prepare(&WebConfig {
            dir: dir.map(Into::into),
            ..WebConfig::default()
        })
        .unwrap();
        Router::new()
            .route("/api/v1/ping", axum::routing::get(|| async { "pong" }))
            .fallback_service(router(web, dev_auth().await))
    }

    async fn get(app: &Router, uri: &str, headers: &[(&str, &str)]) -> Response {
        send(app, Method::GET, uri, headers).await
    }

    async fn send(app: &Router, method: Method, uri: &str, headers: &[(&str, &str)]) -> Response {
        let mut b = Request::builder().method(method).uri(uri);
        for (k, v) in headers {
            b = b.header(*k, *v);
        }
        app.clone()
            .oneshot(b.body(Body::empty()).unwrap())
            .await
            .unwrap()
    }

    async fn body(res: Response) -> String {
        let bytes = axum::body::to_bytes(res.into_body(), usize::MAX)
            .await
            .unwrap();
        String::from_utf8_lossy(&bytes).into_owned()
    }

    fn header_of(res: &Response, name: &str) -> String {
        res.headers()
            .get(name)
            .map(|v| v.to_str().unwrap().to_owned())
            .unwrap_or_default()
    }

    const HTML: (&str, &str) = ("accept", "text/html,application/xhtml+xml");
    const DEV: (&str, &str) = ("x-perry-dev-user", "alice");

    #[test]
    fn prepare_checks_the_directory() {
        let dir = tempfile::tempdir().unwrap();
        let missing = dir.path().join("none");
        let err = prepare(&WebConfig {
            dir: Some(missing.clone()),
            ..WebConfig::default()
        })
        .unwrap_err();
        assert!(err.to_string().contains("not a directory"), "{err}");
        assert!(err.to_string().contains(missing.to_str().unwrap()));
        let err = prepare(&WebConfig {
            dir: Some(dir.path().into()),
            ..WebConfig::default()
        })
        .unwrap_err();
        assert!(err.to_string().contains("no index.html"), "{err}");
        std::fs::write(dir.path().join("index.html"), "x").unwrap();
        assert!(
            prepare(&WebConfig {
                dir: Some(dir.path().into()),
                ..WebConfig::default()
            })
            .is_ok()
        );
        assert!(prepare(&WebConfig::default()).is_ok());
    }

    #[test]
    fn config_parses_and_rejects_unknown_keys() {
        let c: WebConfig = toml::from_str("dir = \"/x\"").unwrap();
        assert_eq!(c.dir.as_deref(), Some(std::path::Path::new("/x")));
        assert!(toml::from_str::<WebConfig>("dirr = \"/x\"").is_err());
    }

    #[test]
    fn the_hosted_origin_is_trusted_by_default_and_the_list_can_be_empty() {
        let c: WebConfig = toml::from_str("").unwrap();
        assert_eq!(c.trusted_client_origins, vec![DEFAULT_HOSTED_ORIGIN]);
        assert_eq!(
            WebConfig::default().trusted_client_origins,
            c.trusted_client_origins
        );
        let c: WebConfig = toml::from_str("trusted_client_origins = []").unwrap();
        assert!(c.trusted_client_origins.is_empty());
    }

    #[test]
    fn enabled_and_the_env_decide_if_the_client_is_served() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("index.html"), "x").unwrap();
        let with_dir = || WebConfig {
            dir: Some(dir.path().into()),
            ..WebConfig::default()
        };
        assert!(prepare(&with_dir()).unwrap().is_enabled());
        assert!(!prepare(&WebConfig::default()).unwrap().is_enabled());
        // `enabled = false` is headless, and the directory is not checked.
        let mut c = WebConfig {
            dir: Some("/no/such/dir".into()),
            enabled: Some(false),
            ..WebConfig::default()
        };
        assert!(!prepare(&c).unwrap().is_enabled());
        // `enabled = true` needs a directory.
        c = WebConfig {
            enabled: Some(true),
            ..WebConfig::default()
        };
        assert!(prepare(&c).unwrap_err().to_string().contains("web.dir"));
        // The environment: not set keeps the config, empty turns it off, a value replaces `dir`.
        let mut c = with_dir();
        c.apply_env_dir(None);
        assert!(prepare(&c).unwrap().is_enabled());
        c.apply_env_dir(Some(""));
        assert!(!prepare(&c).unwrap().is_enabled());
        let mut c = WebConfig::default();
        c.apply_env_dir(Some(dir.path().to_str().unwrap()));
        assert!(prepare(&c).unwrap().is_enabled());
    }

    #[tokio::test]
    async fn without_a_directory_the_root_says_not_installed() {
        let app = app(None).await;
        let res = get(&app, "/", &[HTML]).await;
        assert_eq!(res.status(), StatusCode::NOT_FOUND);
        assert!(header_of(&res, "content-type").starts_with("text/html"));
        assert!(body(res).await.contains("not installed"));
        // The API still works and unknown API paths are not the HTML page.
        assert_eq!(
            get(&app, "/api/v1/ping", &[]).await.status(),
            StatusCode::OK
        );
        let res = get(&app, "/api/v1/nope", &[HTML]).await;
        assert_eq!(res.status(), StatusCode::NOT_FOUND);
        assert!(!body(res).await.contains("not installed"));
    }

    #[tokio::test]
    async fn serves_files_with_content_types_and_cache_headers() {
        let dir = site();
        let app = app(Some(dir.path())).await;
        for (path, ctype) in [
            ("/perry.js", "text/javascript"),
            ("/perry_bg.wasm", "application/wasm"),
            ("/font.woff2", "font/woff2"),
            ("/sub/a.txt", "text/plain"),
        ] {
            // Assets are public: no session and no dev header.
            let res = get(&app, path, &[]).await;
            assert_eq!(res.status(), StatusCode::OK, "{path}");
            assert!(header_of(&res, "content-type").starts_with(ctype), "{path}");
            assert_eq!(header_of(&res, "cache-control"), "no-cache", "{path}");
            assert!(!header_of(&res, "last-modified").is_empty(), "{path}");
        }
    }

    #[test]
    fn hashed_names_need_twelve_lowercase_hex_digits() {
        for yes in [
            "/perry_web.0123456789ab.js",
            "/a/b/perry_web_bg.abcdef012345.wasm",
            "/x.y.0123456789ab.js",
            "/%61pp.0123456789ab.js",
        ] {
            assert!(is_hashed_name(yes), "{yes}");
        }
        for no in [
            "/perry_web.js",
            "/app.0123456789AB.js",
            "/app.0123456789a.js",
            "/app.0123456789abc.js",
            "/app.0123456789ab",
            "/.0123456789ab.js",
            "/app.0123456789ab.js/",
            "/0123456789ab.js",
            "/app.0123456789ag.js",
        ] {
            assert!(!is_hashed_name(no), "{no}");
        }
    }

    #[tokio::test]
    async fn hashed_files_are_immutable_and_other_files_are_not() {
        let dir = site();
        let app = app(Some(dir.path())).await;
        let res = get(&app, "/app.0123456789ab.js", &[]).await;
        assert_eq!(res.status(), StatusCode::OK);
        assert_eq!(
            header_of(&res, "cache-control"),
            "public, max-age=31536000, immutable"
        );
        assert_eq!(header_of(&res, "vary"), "Accept-Encoding");
        // A 304 keeps the long life.
        let modified = header_of(&res, "last-modified");
        let res = get(
            &app,
            "/app.0123456789ab.js",
            &[("if-modified-since", &modified)],
        )
        .await;
        assert_eq!(res.status(), StatusCode::NOT_MODIFIED);
        assert!(header_of(&res, "cache-control").contains("immutable"));
        // The compressed copy of a hashed file has the same policy.
        let res = get(&app, "/app.0123456789ab.js", &[("accept-encoding", "br")]).await;
        assert_eq!(header_of(&res, "content-encoding"), "br");
        assert!(header_of(&res, "cache-control").contains("immutable"));
        // Bad hashes and plain names stay `no-cache`.
        for path in ["/up.0123456789AB.js", "/app.0123456789.js", "/perry.js"] {
            let res = get(&app, path, &[]).await;
            assert_eq!(res.status(), StatusCode::OK, "{path}");
            assert_eq!(header_of(&res, "cache-control"), "no-cache", "{path}");
        }
        // A hashed name that does not exist is a 404 and not cached for ever.
        let res = get(&app, "/app.ffffffffffff.js", &[]).await;
        assert_eq!(res.status(), StatusCode::NOT_FOUND);
        assert_eq!(header_of(&res, "cache-control"), "no-cache");
        // The page and the HTML fall back stay `no-cache`.
        let res = get(&app, "/", &[HTML, DEV]).await;
        assert_eq!(header_of(&res, "cache-control"), "no-cache");
        let res = get(&app, "/app.ffffffffffff.js", &[HTML, DEV]).await;
        assert_eq!(header_of(&res, "cache-control"), "no-cache");
    }

    #[tokio::test]
    async fn range_requests_give_partial_content() {
        let dir = site();
        let app = app(Some(dir.path())).await;
        for path in ["/app.0123456789ab.js", "/perry.js"] {
            let full = get(&app, path, &[]).await;
            assert_eq!(header_of(&full, "accept-ranges"), "bytes", "{path}");
        }
        // A closed range, an open range and a suffix range.
        for (range, want, content_range) in [
            ("bytes=2-4", "234", "bytes 2-4/10"),
            ("bytes=7-", "789", "bytes 7-9/10"),
            ("bytes=-3", "789", "bytes 7-9/10"),
        ] {
            let res = get(&app, "/app.0123456789ab.js", &[("range", range)]).await;
            assert_eq!(res.status(), StatusCode::PARTIAL_CONTENT, "{range}");
            assert_eq!(header_of(&res, "content-range"), content_range);
            assert_eq!(header_of(&res, "content-length"), want.len().to_string());
            // A range on a hashed file keeps the long life.
            assert!(header_of(&res, "cache-control").contains("immutable"));
            assert_eq!(body(res).await, want);
        }
        // A range on a plain file keeps `no-cache`.
        let res = get(&app, "/perry.js", &[("range", "bytes=0-5")]).await;
        assert_eq!(res.status(), StatusCode::PARTIAL_CONTENT);
        assert_eq!(header_of(&res, "cache-control"), "no-cache");
        assert_eq!(body(res).await, "export");
        // A range that starts after the end is a 416 with the size, and it is not cached.
        let res = get(&app, "/app.0123456789ab.js", &[("range", "bytes=50-60")]).await;
        assert_eq!(res.status(), StatusCode::RANGE_NOT_SATISFIABLE);
        assert_eq!(header_of(&res, "content-range"), "bytes */10");
        assert_eq!(header_of(&res, "cache-control"), "no-cache");
        // HEAD with a range has no body.
        let res = send(
            &app,
            Method::HEAD,
            "/app.0123456789ab.js",
            &[("range", "bytes=0-1")],
        )
        .await;
        assert_eq!(res.status(), StatusCode::PARTIAL_CONTENT);
        assert_eq!(body(res).await, "");
    }

    #[tokio::test]
    async fn conditional_requests_give_304_and_head_has_no_body() {
        let dir = site();
        let app = app(Some(dir.path())).await;
        let res = get(&app, "/perry.js", &[]).await;
        let modified = header_of(&res, "last-modified");
        let res = get(&app, "/perry.js", &[("if-modified-since", &modified)]).await;
        assert_eq!(res.status(), StatusCode::NOT_MODIFIED);
        let res = send(&app, Method::HEAD, "/perry.js", &[]).await;
        assert_eq!(res.status(), StatusCode::OK);
        assert!(body(res).await.is_empty());
        let res = send(&app, Method::POST, "/perry.js", &[]).await;
        assert_eq!(res.status(), StatusCode::METHOD_NOT_ALLOWED);
    }

    #[tokio::test]
    async fn serves_a_precompressed_sibling() {
        let dir = site();
        let app = app(Some(dir.path())).await;
        let res = get(&app, "/big.js", &[("accept-encoding", "br, gzip")]).await;
        assert_eq!(header_of(&res, "content-encoding"), "br");
        assert!(header_of(&res, "content-type").starts_with("text/javascript"));
        assert!(header_of(&res, "vary").contains("Accept-Encoding"));
        assert_eq!(body(res).await, "brotli");
        let res = get(&app, "/big.js", &[]).await;
        assert!(header_of(&res, "content-encoding").is_empty());
        assert_eq!(body(res).await, "plain");
    }

    #[tokio::test]
    async fn index_needs_a_session() {
        let dir = site();
        let app = app(Some(dir.path())).await;
        // Dev mode has no login flow, so a page load gets the JSON 401.
        for path in ["/", "/index.html"] {
            let res = get(&app, path, &[HTML]).await;
            assert_eq!(res.status(), StatusCode::UNAUTHORIZED, "{path}");
            let res = get(&app, path, &[HTML, DEV]).await;
            assert_eq!(res.status(), StatusCode::OK, "{path}");
            assert_eq!(header_of(&res, "cache-control"), "no-cache");
            assert!(header_of(&res, "content-type").starts_with("text/html"));
            assert_eq!(body(res).await, "<html>perry app</html>");
        }
    }

    #[tokio::test]
    async fn unknown_paths_fall_back_to_the_index_for_html_only() {
        let dir = site();
        let app = app(Some(dir.path())).await;
        let res = get(&app, "/sessions/abc", &[HTML, DEV]).await;
        assert_eq!(res.status(), StatusCode::OK);
        assert_eq!(body(res).await, "<html>perry app</html>");
        // The fall back is behind the session too.
        let res = get(&app, "/sessions/abc", &[HTML]).await;
        assert_eq!(res.status(), StatusCode::UNAUTHORIZED);
        // A directory path is not listed.
        let res = get(&app, "/sub/", &[DEV]).await;
        assert_eq!(res.status(), StatusCode::NOT_FOUND);
        // No HTML in `Accept`: a plain 404.
        for accept in [&[][..], &[("accept", "*/*")], &[("accept", "image/png")]] {
            let res = get(&app, "/missing.png", accept).await;
            assert_eq!(res.status(), StatusCode::NOT_FOUND);
            assert!(!body(res).await.contains("perry app"));
        }
    }

    #[tokio::test]
    async fn api_paths_never_reach_the_files() {
        let dir = site();
        std::fs::create_dir(dir.path().join("api")).unwrap();
        std::fs::write(dir.path().join("api/x.js"), "leak").unwrap();
        let app = app(Some(dir.path())).await;
        assert_eq!(
            get(&app, "/api/v1/ping", &[]).await.status(),
            StatusCode::OK
        );
        for path in ["/api", "/api/x.js", "/api/v1/nope"] {
            let res = get(&app, path, &[HTML, DEV]).await;
            assert_eq!(res.status(), StatusCode::NOT_FOUND, "{path}");
            assert!(!body(res).await.contains("perry app"), "{path}");
        }
    }

    #[tokio::test]
    async fn path_traversal_is_refused() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("web");
        std::fs::create_dir(&root).unwrap();
        std::fs::write(root.join("index.html"), "<html>perry app</html>").unwrap();
        std::fs::write(dir.path().join("secret.txt"), "secret").unwrap();
        let app = app(Some(&root)).await;
        for path in [
            "/../secret.txt",
            "/%2e%2e/secret.txt",
            "/..%2fsecret.txt",
            "/%2e%2e%2fsecret.txt",
            "/sub/../../secret.txt",
            "/%5c..%5csecret.txt",
            "/sub/%2e%2e/%2e%2e/secret.txt",
        ] {
            let res = get(&app, path, &[]).await;
            assert_ne!(res.status(), StatusCode::OK, "{path}");
            assert!(!body(res).await.contains("secret"), "{path}");
        }
    }

    #[tokio::test]
    async fn encoded_paths_cannot_skip_the_checks() {
        let dir = site();
        std::fs::create_dir(dir.path().join("api")).unwrap();
        std::fs::write(dir.path().join("api/x.js"), "leak").unwrap();
        std::fs::write(dir.path().join("index.html.br"), "brotli index").unwrap();
        std::fs::write(dir.path().join("index.html.gz"), "gzip index").unwrap();
        let app = app(Some(dir.path())).await;
        // The index needs a session, also with an encoded name.
        for path in [
            "/%69ndex.html",
            "/INDEX.HTML",
            "/./index.html",
            "/sub/../index.html",
        ] {
            let res = get(&app, path, &[("accept-encoding", "br")]).await;
            assert_ne!(res.status(), StatusCode::OK, "{path}");
            assert!(!body(res).await.contains("index"), "{path}");
        }
        // Nobody reads the compressed copies of the index as files.
        for path in ["/index.html.br", "/index.html.gz", "/%69ndex.html.br"] {
            let res = get(&app, path, &[DEV]).await;
            assert_eq!(res.status(), StatusCode::NOT_FOUND, "{path}");
        }
        // An encoded `api` is still the API.
        for path in ["/%61pi/x.js", "/%61pi", "/%2Fapi/x.js"] {
            let res = get(&app, path, &[]).await;
            assert_eq!(res.status(), StatusCode::NOT_FOUND, "{path}");
            assert!(!body(res).await.contains("leak"), "{path}");
        }
    }

    #[tokio::test]
    async fn answers_that_depend_on_accept_say_so() {
        let dir = site();
        let app = app(Some(dir.path())).await;
        let res = get(&app, "/missing", &[]).await;
        assert_eq!(res.status(), StatusCode::NOT_FOUND);
        assert!(header_of(&res, "vary").contains("Accept"));
        let res = get(&app, "/missing", &[HTML, DEV]).await;
        assert!(header_of(&res, "vary").contains("Accept"));
        let res = get(&app, "/", &[HTML, DEV]).await;
        assert!(header_of(&res, "vary").contains("Accept"));
    }
}
