//! Parse proxy host names: `<port>--<slug>.<base-domain>`.

use axum::http::HeaderMap;
use axum::http::header::HOST;

/// The parts of a proxy host name.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProxyHost {
    /// The port of the service in the workspace.
    pub port: u16,
    /// The workspace slug.
    pub slug: String,
}

/// An authority without its port, in lower case and without a trailing dot, and the port.
pub(crate) fn split_authority(authority: &str) -> Option<(String, Option<u16>)> {
    if authority.is_empty() || authority.len() > 300 {
        return None;
    }
    let (host, port) = match authority.rsplit_once(':') {
        Some((host, port)) => {
            if port.is_empty() || !port.bytes().all(|b| b.is_ascii_digit()) {
                return None;
            }
            (host, Some(port.parse::<u16>().ok()?))
        }
        None => (authority, None),
    };
    let host = host.strip_suffix('.').unwrap_or(host).to_ascii_lowercase();
    let ok = !host.is_empty()
        && host
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-' || b == b'.');
    ok.then_some((host, port))
}

/// Match a host (with an optional port) against the base domain.
///
/// `base_domain` must be in lower case. The port in `authority` is not the service port.
/// It returns `None` when the host is not a proxy host.
pub fn match_host(authority: &str, base_domain: &str) -> Option<ProxyHost> {
    let (host, _) = split_authority(authority)?;
    let label = host.strip_suffix(base_domain)?.strip_suffix('.')?;
    if label.contains('.') {
        return None;
    }
    let (port, slug) = label.split_once("--")?;
    // Only canonical ports: no sign, no leading zero.
    if port.is_empty()
        || port.len() > 5
        || port.starts_with('0')
        || !port.bytes().all(|b| b.is_ascii_digit())
    {
        return None;
    }
    let port: u16 = port.parse().ok()?;
    if crate::api::validate_slug(slug).is_err() {
        return None;
    }
    Some(ProxyHost {
        port,
        slug: slug.to_owned(),
    })
}

/// Get the authority of a request. The `Host` header must appear at most once. When the
/// URI has an authority (HTTP/2), it must agree with `Host`.
///
/// It returns `Err(())` for a bad request, and `Ok(None)` when there is no authority.
pub(crate) fn request_authority(
    headers: &HeaderMap,
    uri_authority: Option<&str>,
) -> Result<Option<String>, ()> {
    let mut hosts = headers.get_all(HOST).iter();
    let host = match (hosts.next(), hosts.next()) {
        (None, _) => None,
        (Some(v), None) => Some(v.to_str().map_err(|_| ())?),
        _ => return Err(()),
    };
    match (host, uri_authority) {
        (Some(h), Some(u)) if !h.eq_ignore_ascii_case(u) => Err(()),
        (Some(h), _) => Ok(Some(h.to_owned())),
        (None, Some(u)) => Ok(Some(u.to_owned())),
        (None, None) => Ok(None),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const BASE: &str = "ws.example.com";

    fn m(h: &str) -> Option<(u16, String)> {
        match_host(h, BASE).map(|p| (p.port, p.slug))
    }

    #[test]
    fn matches_proxy_hosts() {
        assert_eq!(m("3000--demo.ws.example.com"), Some((3000, "demo".into())));
        assert_eq!(m("3000--DEMO.WS.Example.com."), Some((3000, "demo".into())));
        assert_eq!(m("80--a--b.ws.example.com:8443"), Some((80, "a--b".into())));
        assert_eq!(m("65535--a.ws.example.com"), Some((65535, "a".into())));
    }

    #[test]
    fn rejects_other_hosts() {
        for h in [
            "ws.example.com",
            "demo.ws.example.com",
            "3000--demo.example.com",
            "3000--demo.x.ws.example.com",
            "3000--demo.ws.example.com.evil.net",
            "3000--demoXws.example.com",
            "0--demo.ws.example.com",
            "03000--demo.ws.example.com",
            "65536--demo.ws.example.com",
            "+80--demo.ws.example.com",
            "3000--.ws.example.com",
            "3000---demo.ws.example.com",
            "3000--demo-.ws.example.com",
            "3000--de_mo.ws.example.com",
            "3000--demo.ws.example.com:",
            "3000--demo.ws.example.com:80x",
            "[::1]:80",
            "",
        ] {
            assert_eq!(m(h), None, "{h}");
        }
    }

    #[test]
    fn authority_rules() {
        let mut h = HeaderMap::new();
        assert_eq!(request_authority(&h, None), Ok(None));
        assert_eq!(request_authority(&h, Some("a.b")), Ok(Some("a.b".into())));
        h.append(HOST, "A.b".parse().unwrap());
        assert_eq!(request_authority(&h, Some("a.B")), Ok(Some("A.b".into())));
        assert_eq!(request_authority(&h, Some("c.d")), Err(()));
        h.append(HOST, "a.b".parse().unwrap());
        assert_eq!(request_authority(&h, None), Err(()));
    }
}
