//! Validation of the redirect targets of the login route.

use url::{Host, Url};

/// The longest value that the server accepts for the return path or the client state.
pub(crate) const MAX_PARAM_LEN: usize = 2048;

/// Accept only `http://127.0.0.1:<port>/...` and `http://localhost:<port>/...`.
///
/// The URL must have an explicit port, no user info and no fragment. It must not have the
/// query parameters `code`, `state` or `error`, because the server sets them.
pub(crate) fn desktop_redirect(input: &str) -> Option<Url> {
    if input.len() > MAX_PARAM_LEN {
        return None;
    }
    let url = Url::parse(input).ok()?;
    let host_ok = match url.host()? {
        Host::Domain(d) => d.eq_ignore_ascii_case("localhost"),
        Host::Ipv4(ip) => ip == std::net::Ipv4Addr::LOCALHOST,
        Host::Ipv6(_) => false,
    };
    let reserved = url
        .query_pairs()
        .any(|(k, _)| matches!(k.as_ref(), "code" | "state" | "error"));
    let ok = url.scheme() == "http"
        && host_ok
        && url.port().is_some_and(|p| p != 0)
        && url.username().is_empty()
        && url.password().is_none()
        && url.fragment().is_none()
        && !reserved;
    ok.then_some(url)
}

/// Accept only a path on this server: it starts with one `/` and has no scheme or host.
pub(crate) fn web_return_path(input: &str) -> Option<String> {
    let ok = input.len() <= MAX_PARAM_LEN
        && input.starts_with('/')
        && !input.starts_with("//")
        && !input.contains('\\')
        && !input.chars().any(char::is_control);
    ok.then(|| input.to_owned())
}

/// Add the one-time code and the client state to a loopback redirect.
pub(crate) fn with_code(mut url: Url, code: &str, state: &str) -> Url {
    url.query_pairs_mut()
        .append_pair("code", code)
        .append_pair("state", state);
    url
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn loopback_redirects() {
        assert!(desktop_redirect("http://127.0.0.1:4567/cb").is_some());
        assert!(desktop_redirect("http://localhost:4567/cb?x=1").is_some());
        for bad in [
            "https://127.0.0.1:4567/cb",
            "http://127.0.0.1/cb",
            "http://127.0.0.1:0/cb",
            "http://evil.example:4567/cb",
            "http://localhost.evil.example:4567/cb",
            "http://127.0.0.1:4567@evil.example/cb",
            "http://user@127.0.0.1:4567/cb",
            "http://[::1]:4567/cb",
            "http://127.0.0.1:4567/cb#frag",
            "http://127.0.0.1:4567/cb?code=x",
            "http://127.0.0.1:4567/cb?state=x",
            "http://0.0.0.0:4567/cb",
            "//127.0.0.1:4567/cb",
            "javascript:alert(1)",
            "",
        ] {
            assert!(desktop_redirect(bad).is_none(), "{bad}");
        }
    }

    #[test]
    fn web_paths() {
        assert_eq!(web_return_path("/").as_deref(), Some("/"));
        assert_eq!(web_return_path("/w/1?a=b").as_deref(), Some("/w/1?a=b"));
        for bad in [
            "//evil.example",
            "https://evil.example",
            "/\\evil",
            "a",
            "",
            "/a\nb",
        ] {
            assert!(web_return_path(bad).is_none(), "{bad}");
        }
    }

    #[test]
    fn code_is_appended() {
        let u = Url::parse("http://127.0.0.1:1/cb?x=1").unwrap();
        let u = with_code(u, "c&d", "s t");
        assert_eq!(u.as_str(), "http://127.0.0.1:1/cb?x=1&code=c%26d&state=s+t");
    }
}
