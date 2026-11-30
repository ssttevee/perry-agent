//! Map the server URL to the enroll URL and the WebSocket URL.

use crate::error::{Error, Result};

fn split_scheme(url: &str) -> Result<(&str, &str)> {
    let (scheme, rest) = url
        .split_once("://")
        .ok_or_else(|| Error::Config(format!("not a URL: {url}")))?;
    Ok((scheme, rest.trim_end_matches('/')))
}

/// `http`/`ws` become `http`, `https`/`wss` become `https`. No trailing slash.
pub fn http_base(url: &str) -> Result<String> {
    let (scheme, rest) = split_scheme(url)?;
    match scheme {
        "http" | "ws" => Ok(format!("http://{rest}")),
        "https" | "wss" => Ok(format!("https://{rest}")),
        other => Err(Error::Config(format!("unsupported URL scheme {other:?}"))),
    }
}

/// The WebSocket URL of `GET /executor/connect`.
pub fn connect_url(url: &str) -> Result<String> {
    let (scheme, rest) = split_scheme(url)?;
    let ws = match scheme {
        "http" | "ws" => "ws",
        "https" | "wss" => "wss",
        other => return Err(Error::Config(format!("unsupported URL scheme {other:?}"))),
    };
    Ok(format!("{ws}://{rest}/executor/connect"))
}

/// The URL of `POST /api/v1/executors/enroll`.
pub fn enroll_url(url: &str) -> Result<String> {
    Ok(format!("{}/api/v1/executors/enroll", http_base(url)?))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn maps_schemes() {
        assert_eq!(
            connect_url("http://h:1/").unwrap(),
            "ws://h:1/executor/connect"
        );
        assert_eq!(
            connect_url("https://h").unwrap(),
            "wss://h/executor/connect"
        );
        assert_eq!(
            connect_url("wss://h/x").unwrap(),
            "wss://h/x/executor/connect"
        );
        assert_eq!(
            enroll_url("ws://h:1").unwrap(),
            "http://h:1/api/v1/executors/enroll"
        );
        assert_eq!(
            enroll_url("https://h/").unwrap(),
            "https://h/api/v1/executors/enroll"
        );
        assert!(connect_url("ftp://h").is_err());
        assert!(connect_url("h").is_err());
    }
}
