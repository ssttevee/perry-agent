//! Header rules of the proxy.

use axum::http::header::{
    AUTHORIZATION, CONNECTION, COOKIE, HeaderName, SET_COOKIE, TRANSFER_ENCODING, UPGRADE,
};
use axum::http::{HeaderMap, HeaderValue};

use crate::auth::{DEV_USER_HEADER, TOKEN_PREFIX};

const HOP_BY_HOP: [&str; 8] = [
    "connection",
    "keep-alive",
    "proxy-authenticate",
    "proxy-authorization",
    "proxy-connection",
    "te",
    "trailer",
    "upgrade",
];

/// True when the headers ask for a protocol upgrade (WebSocket).
pub(crate) fn is_upgrade(headers: &HeaderMap) -> bool {
    headers.contains_key(UPGRADE)
        && headers
            .get_all(CONNECTION)
            .iter()
            .filter_map(|v| v.to_str().ok())
            .flat_map(|v| v.split(','))
            .any(|t| t.trim().eq_ignore_ascii_case("upgrade"))
}

/// Remove the hop-by-hop headers and each header that `Connection` names.
pub(crate) fn strip_hop_by_hop(headers: &mut HeaderMap) {
    let named: Vec<HeaderName> = headers
        .get_all(CONNECTION)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(','))
        .filter_map(|t| HeaderName::from_bytes(t.trim().as_bytes()).ok())
        .collect();
    for name in named {
        headers.remove(name);
    }
    for name in HOP_BY_HOP {
        headers.remove(name);
    }
    headers.remove(TRANSFER_ENCODING);
}

/// Get one cookie. A name with two different values gives `None`.
pub(crate) fn get_cookie(headers: &HeaderMap, name: &str) -> Option<String> {
    let mut found: Option<&str> = None;
    for value in headers.get_all(COOKIE) {
        let Ok(value) = value.to_str() else { continue };
        for pair in value.split(';') {
            let Some((k, v)) = pair.trim().split_once('=') else {
                continue;
            };
            if k == name && !v.is_empty() {
                match found {
                    Some(old) if old != v => return None,
                    _ => found = Some(v),
                }
            }
        }
    }
    found.map(str::to_owned)
}

/// Prepare the headers of the upstream request. It removes everything that carries a Perry
/// credential. Other cookies and headers stay.
pub(crate) fn clean_request(headers: &mut HeaderMap, secret_cookies: &[&str]) {
    strip_hop_by_hop(headers);
    for name in ["forwarded", "x-forwarded-proto", "x-forwarded-host"] {
        headers.remove(name);
    }
    headers.remove(DEV_USER_HEADER);
    // Check every value. One Perry token removes all `Authorization` headers.
    let perry_bearer = format!("bearer {}", TOKEN_PREFIX.to_ascii_lowercase());
    if headers.get_all(AUTHORIZATION).iter().any(|v| {
        v.to_str().map_or(true, |t| {
            t.trim_start()
                .to_ascii_lowercase()
                .starts_with(&perry_bearer)
        })
    }) {
        headers.remove(AUTHORIZATION);
    }
    let kept: Vec<String> = headers
        .get_all(COOKIE)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(';'))
        .map(str::trim)
        .filter(|p| !p.is_empty())
        .filter(|p| {
            let name = p.split_once('=').map_or(*p, |(k, _)| k);
            !secret_cookies.contains(&name)
        })
        .map(str::to_owned)
        .collect();
    headers.remove(COOKIE);
    if !kept.is_empty()
        && let Ok(v) = HeaderValue::from_str(&kept.join("; "))
    {
        headers.insert(COOKIE, v);
    }
}

/// Prepare the headers of the response to the client. It drops `Set-Cookie` values for the
/// Perry cookies. It removes the `Domain` attribute of other cookies, so a workspace
/// service cannot set a cookie for the base domain or for the main host.
pub(crate) fn clean_response(headers: &mut HeaderMap, secret_cookies: &[&str]) {
    strip_hop_by_hop(headers);
    let cookies: Vec<HeaderValue> = headers.get_all(SET_COOKIE).iter().cloned().collect();
    headers.remove(SET_COOKIE);
    for value in cookies {
        let Ok(text) = value.to_str() else { continue };
        let name = text.split_once('=').map_or(text, |(k, _)| k).trim();
        if secret_cookies.contains(&name) {
            continue;
        }
        // The first part is `name=value`. The others are attributes. A browser trims the
        // attribute name, so `Domain =x` also sets a domain.
        let parts: Vec<&str> = text
            .split(';')
            .enumerate()
            .filter(|(i, p)| {
                *i == 0
                    || !p
                        .split_once('=')
                        .map_or(*p, |(k, _)| k)
                        .trim()
                        .eq_ignore_ascii_case("domain")
            })
            .map(|(_, p)| p)
            .collect();
        if let Ok(v) = HeaderValue::from_str(&parts.join(";")) {
            headers.append(SET_COOKIE, v);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn map(pairs: &[(&str, &str)]) -> HeaderMap {
        let mut h = HeaderMap::new();
        for (k, v) in pairs {
            h.append(
                HeaderName::from_bytes(k.as_bytes()).unwrap(),
                v.parse().unwrap(),
            );
        }
        h
    }

    #[test]
    fn hop_by_hop() {
        let mut h = map(&[
            ("connection", "keep-alive, X-Secret"),
            ("x-secret", "1"),
            ("keep-alive", "timeout=5"),
            ("te", "trailers"),
            ("transfer-encoding", "chunked"),
            ("x-keep", "1"),
        ]);
        strip_hop_by_hop(&mut h);
        assert_eq!(h.len(), 1);
        assert!(h.contains_key("x-keep"));
    }

    #[test]
    fn upgrade_detect() {
        assert!(is_upgrade(&map(&[
            ("connection", "keep-alive, Upgrade"),
            ("upgrade", "websocket")
        ])));
        assert!(!is_upgrade(&map(&[("upgrade", "websocket")])));
        assert!(!is_upgrade(&map(&[("connection", "upgrade")])));
    }

    #[test]
    fn request_credentials_are_removed() {
        let mut h = map(&[
            ("cookie", "a=1; perry_proxy=tok; perry_session=s"),
            ("cookie", "b=2"),
            ("authorization", "Bearer pry_abc"),
            ("x-perry-dev-user", "alice"),
            ("x-forwarded-host", "evil"),
            ("forwarded", "for=1.2.3.4"),
        ]);
        clean_request(&mut h, &["perry_proxy", "perry_session"]);
        assert_eq!(h.get(COOKIE).unwrap(), "a=1; b=2");
        assert!(!h.contains_key(AUTHORIZATION));
        assert!(!h.contains_key("x-perry-dev-user"));
        assert!(!h.contains_key("x-forwarded-host"));
        assert!(!h.contains_key("forwarded"));
        let mut h = map(&[
            ("authorization", "Bearer app-token"),
            ("cookie", "perry_proxy=x"),
        ]);
        clean_request(&mut h, &["perry_proxy"]);
        assert_eq!(h.get(AUTHORIZATION).unwrap(), "Bearer app-token");
        assert!(!h.contains_key(COOKIE));
    }

    #[test]
    fn response_cookies() {
        let mut h = map(&[
            ("set-cookie", "perry_proxy=evil; Path=/"),
            ("set-cookie", "a=1; Domain=example.com; Path=/; HttpOnly"),
            ("set-cookie", "b=2; Path=/"),
            ("set-cookie", "c=3; Domain =perry.test; Path=/"),
            ("set-cookie", "d=4; Path=/; DOMAIN\t= x.test"),
            ("set-cookie", "e=5; Path=/; Domain"),
        ]);
        clean_response(&mut h, &["perry_proxy"]);
        let all: Vec<_> = h
            .get_all(SET_COOKIE)
            .iter()
            .map(|v| v.to_str().unwrap())
            .collect();
        assert_eq!(
            all,
            [
                "a=1; Path=/; HttpOnly",
                "b=2; Path=/",
                "c=3; Path=/",
                "d=4; Path=/",
                "e=5; Path=/"
            ]
        );
    }

    #[test]
    fn cookie_get() {
        let h = map(&[("cookie", "x=1; p=tok")]);
        assert_eq!(get_cookie(&h, "p").as_deref(), Some("tok"));
        let h = map(&[("cookie", "p=a"), ("cookie", "p=b")]);
        assert_eq!(get_cookie(&h, "p"), None);
    }
}
