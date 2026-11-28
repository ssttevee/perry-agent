//! Cookie helpers. The server builds `Set-Cookie` by hand. Values are base64url, so no escaping.

use axum::http::{HeaderMap, HeaderValue, header};

/// The path of the cookie that binds a pending login to its browser.
pub(crate) const BINDER_PATH: &str = "/api/v1/auth";
/// The name of the cookie that binds one pending login to its browser. Each login has its own
/// cookie, so two logins in two tabs do not replace each other.
pub(crate) fn binder_cookie_name(state: &str) -> String {
    let hash = crate::auth::token::hash_secret(state);
    let mut name = String::from("perry_login_");
    for b in &hash[..8] {
        name.push_str(&format!("{b:02x}"));
    }
    name
}

/// Build a `Set-Cookie` value. The cookie is `HttpOnly` and `SameSite=Lax`.
pub(crate) fn set(
    name: &str,
    value: &str,
    path: &str,
    max_age_secs: u64,
    secure: bool,
) -> HeaderValue {
    let mut s =
        format!("{name}={value}; Path={path}; Max-Age={max_age_secs}; HttpOnly; SameSite=Lax");
    if secure {
        s.push_str("; Secure");
    }
    HeaderValue::from_str(&s).expect("cookie parts are ASCII without control characters")
}

/// Build a `Set-Cookie` value that removes the cookie.
pub(crate) fn clear(name: &str, path: &str, secure: bool) -> HeaderValue {
    set(name, "", path, 0, secure)
}

/// Get the value of a cookie. It returns `None` when the cookie is missing or appears twice
/// with different values.
pub(crate) fn get(headers: &HeaderMap, name: &str) -> Option<String> {
    let mut found: Option<String> = None;
    for value in headers.get_all(header::COOKIE) {
        let Ok(value) = value.to_str() else { continue };
        for pair in value.split(';') {
            let Some((k, v)) = pair.trim().split_once('=') else {
                continue;
            };
            if k == name && !v.is_empty() {
                match &found {
                    Some(old) if old != v => return None,
                    _ => found = Some(v.to_owned()),
                }
            }
        }
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn flags() {
        let v = set("a", "b", "/", 60, true);
        assert_eq!(
            v.to_str().unwrap(),
            "a=b; Path=/; Max-Age=60; HttpOnly; SameSite=Lax; Secure"
        );
        assert!(
            !set("a", "b", "/", 60, false)
                .to_str()
                .unwrap()
                .contains("Secure")
        );
        assert!(
            clear("a", "/", true)
                .to_str()
                .unwrap()
                .contains("Max-Age=0")
        );
    }

    #[test]
    fn parse() {
        let mut h = HeaderMap::new();
        h.insert(
            header::COOKIE,
            "x=1; perry_session=tok; y=2".parse().unwrap(),
        );
        assert_eq!(get(&h, "perry_session").as_deref(), Some("tok"));
        assert_eq!(get(&h, "none"), None);
        h.append(header::COOKIE, "perry_session=other".parse().unwrap());
        assert_eq!(get(&h, "perry_session"), None);
    }
}
