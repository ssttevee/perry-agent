//! The pure part of the hosted client sign-in (design-v7 section 7): the PKCE values, the login
//! URL and the check of the callback. The browser part (random bytes, storage, navigation) is
//! in `perry-web`.

use crate::error::{Error, Result};
use crate::ids::ServerId;
use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use url::Url;

/// How long a started sign-in stays valid. The one-time code of the server is valid for less.
pub const PENDING_TTL_MS: f64 = 10. * 60. * 1000.;

/// The number of random bytes for the verifier and the state. 32 bytes give 43 characters.
pub const RANDOM_BYTES: usize = 32;

/// The PKCE verifier from random bytes (43 to 128 characters of the unreserved set).
pub fn verifier_from_bytes(bytes: &[u8]) -> String {
    URL_SAFE_NO_PAD.encode(bytes)
}

/// `BASE64URL(SHA256(verifier))`, 43 characters.
pub fn challenge(verifier: &str) -> String {
    URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()))
}

/// The sign-in that the client started and that the callback must finish. The client keeps it
/// in the browser storage while the page is away at the server.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct PendingSignIn {
    pub server: ServerId,
    pub verifier: String,
    pub state: String,
    /// The time of the start, in milliseconds since the epoch.
    pub started_ms: f64,
}

impl PendingSignIn {
    /// Make a sign-in from random bytes (at least [`RANDOM_BYTES`] for each of the two).
    pub fn new(server: ServerId, verifier_bytes: &[u8], state_bytes: &[u8], now_ms: f64) -> Self {
        Self {
            server,
            verifier: verifier_from_bytes(verifier_bytes),
            state: verifier_from_bytes(state_bytes),
            started_ms: now_ms,
        }
    }

    pub fn is_fresh(&self, now_ms: f64) -> bool {
        now_ms >= self.started_ms && now_ms - self.started_ms <= PENDING_TTL_MS
    }

    /// The URL to open in the browser: the login of the server with the web redirect.
    pub fn login_url(&self, server_base_url: &str, redirect: &str) -> Result<String> {
        let mut url = Url::parse(&format!(
            "{}/api/v1/auth/login",
            server_base_url.trim_end_matches('/')
        ))
        .map_err(|e| Error::SignIn(format!("bad server URL: {e}")))?;
        url.query_pairs_mut()
            .append_pair("client", "hosted")
            .append_pair("redirect", redirect)
            .append_pair("state", &self.state)
            .append_pair("code_challenge", &challenge(&self.verifier));
        Ok(url.into())
    }
}

/// What the query of the page says about a sign-in.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Callback {
    /// The query has no sign-in keys.
    None,
    Code {
        code: String,
        state: Option<String>,
    },
    /// The server (or the OIDC provider) sent `error`.
    Error(String),
}

const CALLBACK_KEYS: [&str; 3] = ["code", "state", "error"];

fn query_pairs(search: &str) -> Vec<(String, String)> {
    let search = search.strip_prefix('?').unwrap_or(search);
    url::form_urlencoded::parse(search.as_bytes())
        .map(|(k, v)| (k.into_owned(), v.into_owned()))
        .collect()
}

/// Read the callback from the query of the page (`location.search`).
pub fn parse_callback(search: &str) -> Callback {
    let pairs = query_pairs(search);
    let find = |name: &str| {
        pairs
            .iter()
            .find(|(k, _)| k == name)
            .map(|(_, v)| v.clone())
    };
    if let Some(error) = find("error") {
        return Callback::Error(error);
    }
    match find("code") {
        Some(code) if !code.is_empty() => Callback::Code {
            code,
            state: find("state"),
        },
        _ => Callback::None,
    }
}

/// The query without the sign-in keys, with a leading `?`, or an empty text when nothing is
/// left. Other keys stay.
pub fn strip_callback(search: &str) -> String {
    let rest: Vec<(String, String)> = query_pairs(search)
        .into_iter()
        .filter(|(k, _)| !CALLBACK_KEYS.contains(&k.as_str()))
        .collect();
    if rest.is_empty() {
        return String::new();
    }
    let mut out = url::form_urlencoded::Serializer::new(String::new());
    out.extend_pairs(rest);
    format!("?{}", out.finish())
}

/// Check the callback against the pending sign-in. Return the code to exchange.
pub fn accept_callback(
    pending: &PendingSignIn,
    callback: &Callback,
    now_ms: f64,
) -> Result<String> {
    match callback {
        Callback::None => Err(Error::SignIn("the page has no sign-in code".to_owned())),
        Callback::Error(e) => Err(Error::SignIn(format!(
            "the server refused the sign-in: {e}"
        ))),
        Callback::Code { code, state } => {
            if !pending.is_fresh(now_ms) {
                return Err(Error::SignIn(
                    "the sign-in took too long: try again".to_owned(),
                ));
            }
            if state.as_deref() != Some(pending.state.as_str()) {
                return Err(Error::SignIn("the sign-in state does not match".to_owned()));
            }
            Ok(code.clone())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_challenge_follows_rfc_7636() {
        // The example of RFC 7636, appendix B.
        assert_eq!(
            challenge("dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk"),
            "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM"
        );
    }

    #[test]
    fn a_verifier_of_32_bytes_has_43_allowed_characters() {
        let v = verifier_from_bytes(&[0xff; RANDOM_BYTES]);
        assert_eq!(v.len(), 43);
        assert!(
            v.chars()
                .all(|c| c.is_ascii_alphanumeric() || "-._~".contains(c))
        );
        assert_eq!(challenge(&v).len(), 43);
    }

    fn pending() -> PendingSignIn {
        PendingSignIn::new(ServerId(3), &[1; 32], &[2; 32], 1_000.)
    }

    #[test]
    fn the_login_url_has_the_wire_format() {
        let p = pending();
        let url = p
            .login_url("https://s.test/", "https://me.github.io/perry-agent/")
            .unwrap();
        let url = Url::parse(&url).unwrap();
        assert_eq!(url.path(), "/api/v1/auth/login");
        let get = |k: &str| {
            url.query_pairs()
                .find(|(n, _)| n == k)
                .map(|(_, v)| v.into_owned())
        };
        assert_eq!(get("client").as_deref(), Some("hosted"));
        assert_eq!(
            get("redirect").as_deref(),
            Some("https://me.github.io/perry-agent/")
        );
        assert_eq!(get("state"), Some(p.state.clone()));
        assert_eq!(get("code_challenge"), Some(challenge(&p.verifier)));
    }

    #[test]
    fn the_callback_is_read_and_stripped() {
        assert_eq!(parse_callback(""), Callback::None);
        assert_eq!(
            parse_callback("?code=abc&state=xyz&a=1"),
            Callback::Code {
                code: "abc".to_owned(),
                state: Some("xyz".to_owned())
            }
        );
        assert_eq!(
            parse_callback("?error=access_denied"),
            Callback::Error("access_denied".to_owned())
        );
        assert_eq!(
            strip_callback("?code=abc&state=xyz&a=1&b=x%20y"),
            "?a=1&b=x+y"
        );
        assert_eq!(strip_callback("?code=abc&state=xyz"), "");
        assert_eq!(strip_callback(""), "");
    }

    #[test]
    fn a_callback_needs_the_right_state_and_a_fresh_sign_in() {
        let p = pending();
        let ok = Callback::Code {
            code: "c".to_owned(),
            state: Some(p.state.clone()),
        };
        assert_eq!(accept_callback(&p, &ok, 2_000.).unwrap(), "c");
        let wrong = Callback::Code {
            code: "c".to_owned(),
            state: Some("other".to_owned()),
        };
        assert!(accept_callback(&p, &wrong, 2_000.).is_err());
        let missing = Callback::Code {
            code: "c".to_owned(),
            state: None,
        };
        assert!(accept_callback(&p, &missing, 2_000.).is_err());
        assert!(accept_callback(&p, &ok, 1_000. + PENDING_TTL_MS + 1.).is_err());
        assert!(accept_callback(&p, &ok, 10.).is_err());
        assert!(accept_callback(&p, &Callback::Error("denied".to_owned()), 2_000.).is_err());
        assert!(accept_callback(&p, &Callback::None, 2_000.).is_err());
    }
}
