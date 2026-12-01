//! Desktop sign-in (design section 6.2). Native builds only.
//!
//! 1. Start a loopback HTTP listener on `127.0.0.1` with a random port.
//! 2. Open `<server>/api/v1/auth/login?client=desktop&redirect=http://127.0.0.1:<port>/cb&state=<nonce>`
//!    in the system browser.
//! 3. The server redirects the browser to the loopback URL with a one-time `code`.
//! 4. Exchange the code at `POST /api/v1/auth/token`.
//!
//! The caller stores the token ([`crate::ClientStore::sign_in`] does it). This module never
//! logs the code or the token.

use crate::error::{Error, Result};
use crate::http::Api;
use perry_protocol::rest::{TokenRequest, TokenResponse};
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use url::Url;

/// Opens a URL in the browser of the user.
pub trait BrowserOpener: Send + Sync {
    fn open(&self, url: &str) -> std::io::Result<()>;
}

/// Opens the system browser with `open`, `xdg-open` or `cmd /c start`.
#[derive(Debug, Default, Clone, Copy)]
pub struct SystemBrowser;

impl BrowserOpener for SystemBrowser {
    fn open(&self, url: &str) -> std::io::Result<()> {
        let mut cmd = if cfg!(target_os = "macos") {
            std::process::Command::new("open")
        } else if cfg!(target_os = "windows") {
            let mut c = std::process::Command::new("cmd");
            c.args(["/c", "start", ""]);
            c
        } else {
            std::process::Command::new("xdg-open")
        };
        cmd.arg(url).spawn().map(|_| ())
    }
}

const CALLBACK_PATH: &str = "/cb";
const PAGE: &str =
    "<!doctype html><title>Perry</title><p>You are signed in. You can close this window.";

fn random_state() -> Result<String> {
    let mut bytes = [0u8; 16];
    getrandom::fill(&mut bytes).map_err(|e| Error::SignIn(format!("no random source: {e}")))?;
    Ok(bytes.iter().map(|b| format!("{b:02x}")).collect())
}

/// Run the sign-in flow and return the token response.
pub async fn desktop_sign_in(
    api: &Api,
    opener: &dyn BrowserOpener,
    timeout: Duration,
) -> Result<TokenResponse> {
    let listener = TcpListener::bind("127.0.0.1:0")
        .await
        .map_err(|e| Error::SignIn(format!("cannot listen on loopback: {e}")))?;
    let port = listener
        .local_addr()
        .map_err(|e| Error::SignIn(e.to_string()))?
        .port();
    let state = random_state()?;
    let redirect = format!("http://127.0.0.1:{port}{CALLBACK_PATH}");
    let mut login = Url::parse(&format!("{}/api/v1/auth/login", api.base_url()))
        .map_err(|e| Error::SignIn(format!("bad server URL: {e}")))?;
    login
        .query_pairs_mut()
        .append_pair("client", "desktop")
        .append_pair("redirect", &redirect)
        .append_pair("state", &state);
    opener
        .open(login.as_str())
        .map_err(|e| Error::SignIn(format!("cannot open the browser: {e}")))?;
    let code = tokio::time::timeout(timeout, wait_for_callback(&listener, &state))
        .await
        .map_err(|_| Error::SignIn("timeout while the browser signs in".to_owned()))??;
    api.exchange_code(&TokenRequest {
        code,
        name: None,
        code_verifier: None,
    })
    .await
}

/// Accept connections until one has the callback. Other requests get `404`.
async fn wait_for_callback(listener: &TcpListener, state: &str) -> Result<String> {
    loop {
        let (mut stream, _) = listener
            .accept()
            .await
            .map_err(|e| Error::SignIn(e.to_string()))?;
        let Some(target) = read_target(&mut stream).await else {
            continue;
        };
        let Ok(url) = Url::parse(&format!("http://127.0.0.1{target}")) else {
            respond(&mut stream, "400 Bad Request", "bad request").await;
            continue;
        };
        if url.path() != CALLBACK_PATH {
            respond(&mut stream, "404 Not Found", "not found").await;
            continue;
        }
        let param = |name: &str| {
            url.query_pairs()
                .find(|(k, _)| k == name)
                .map(|(_, v)| v.into_owned())
        };
        if param("state").as_deref() != Some(state) {
            respond(&mut stream, "400 Bad Request", "state does not match").await;
            return Err(Error::SignIn(
                "the callback state does not match".to_owned(),
            ));
        }
        return match param("code") {
            Some(code) if !code.is_empty() => {
                respond(&mut stream, "200 OK", PAGE).await;
                Ok(code)
            }
            _ => {
                respond(&mut stream, "400 Bad Request", "no code").await;
                Err(Error::SignIn("the callback has no code".to_owned()))
            }
        };
    }
}

/// Read the request target of a `GET` request line.
async fn read_target(stream: &mut TcpStream) -> Option<String> {
    let mut buf = Vec::new();
    let mut chunk = [0u8; 1024];
    while !buf.windows(2).any(|w| w == b"\r\n") && buf.len() < 8192 {
        let n = stream.read(&mut chunk).await.ok()?;
        if n == 0 {
            break;
        }
        buf.extend_from_slice(&chunk[..n]);
    }
    let line = String::from_utf8_lossy(&buf);
    let line = line.lines().next()?;
    let mut parts = line.split_whitespace();
    (parts.next()? == "GET").then(|| parts.next().map(str::to_owned))?
}

async fn respond(stream: &mut TcpStream, status: &str, body: &str) {
    let response = format!(
        "HTTP/1.1 {status}\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    let _ = stream.write_all(response.as_bytes()).await;
    let _ = stream.shutdown().await;
}
