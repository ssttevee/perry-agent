//! The two modes of the web client (design-v7 section 2).
//!
//! The same bundle runs *served* (a Perry server serves it at its own origin) or *hosted* (a
//! static host serves it, for example GitHub Pages). At start the client asks its own origin
//! for `api/v1/version`.

use crate::cache::{Cache, ServerConfig};
use crate::error::Result;
use crate::http::Api;
use crate::ids::ServerId;
use perry_protocol::rest::VersionResponse;
use std::time::Duration;

/// How long the start waits for the answer of the own origin.
pub const PROBE_TIMEOUT: Duration = Duration::from_secs(5);

/// The name of the own server in the list.
pub const OWN_SERVER_NAME: &str = "Perry";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ClientMode {
    /// A Perry server serves this client. That server is always in the list and uses the
    /// cookie session.
    Served,
    /// A static host serves this client. The list has only the servers that the user added.
    Hosted,
}

/// Decide the mode from the answer of `api/v1/version` of the own origin. `None` means that
/// there was no valid answer: no server, an error page, or a timeout.
pub fn classify(answer: Option<&VersionResponse>) -> ClientMode {
    match answer {
        Some(v) if v.service == "perry" && v.web_client => ClientMode::Served,
        _ => ClientMode::Hosted,
    }
}

/// Ask a server for its version. No credentials are sent.
pub async fn probe_version(base_url: &str) -> Result<VersionResponse> {
    Api::new(reqwest::Client::new(), base_url, None)
        .version()
        .await
}

/// Find the mode of the client at `origin`. `saved` is the server list of the last visit.
///
/// A definite answer decides: a Perry answer with `web_client`, or any other answer (a static
/// host gives 404). When the request does not reach the origin at all (no network, a timeout),
/// the saved list decides: if it has the origin, the client was served there before, so it is
/// served now. The service worker starts the shell offline, and the mode must not change.
pub async fn detect_mode(origin: &str, saved: &[ServerConfig]) -> ClientMode {
    use futures::future::{Either, select};
    let probe = std::pin::pin!(probe_version(origin));
    let timeout = std::pin::pin!(crate::rt::sleep(PROBE_TIMEOUT));
    let unreachable = match select(probe, timeout).await {
        Either::Left((Ok(version), _)) => return classify(Some(&version)),
        Either::Left((Err(crate::Error::Network(e)), _)) => {
            tracing::info!("the own origin does not answer: {e}");
            true
        }
        Either::Left((Err(e), _)) => {
            tracing::info!("the own origin is not a Perry server: {e}");
            false
        }
        Either::Right(_) => {
            tracing::info!("the own origin did not answer in time");
            true
        }
    };
    if unreachable && saved.iter().any(|c| same_server_url(&c.base_url, origin)) {
        ClientMode::Served
    } else {
        ClientMode::Hosted
    }
}

/// Make sure that the list has the own server in served mode. Return its ID (`None` in hosted
/// mode). An entry that exists keeps its ID, name and token.
pub fn reconcile_own_server(
    cache: &dyn Cache,
    origin: &str,
    mode: ClientMode,
) -> Result<Option<ServerId>> {
    if mode != ClientMode::Served {
        return Ok(None);
    }
    let origin = origin.trim_end_matches('/');
    if let Some(found) = cache
        .list_servers()?
        .into_iter()
        .find(|c| same_server_url(&c.base_url, origin))
    {
        return Ok(Some(found.id));
    }
    Ok(Some(cache.add_server(OWN_SERVER_NAME, origin)?.id))
}

/// Can the user remove this server? The own server of a served client stays.
pub fn can_remove_server(own: Option<ServerId>, server: ServerId) -> bool {
    own != Some(server)
}

/// Do two base URLs name the same server? The case and a trailing slash do not matter.
pub fn same_server_url(a: &str, b: &str) -> bool {
    a.trim_end_matches('/')
        .eq_ignore_ascii_case(b.trim_end_matches('/'))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::cache::MemoryCache;

    fn version(service: &str, web_client: bool) -> VersionResponse {
        VersionResponse {
            service: service.to_owned(),
            version: "0.0.1".to_owned(),
            protocol: 1,
            web_client,
            build: None,
            private_sessions: false,
        }
    }

    #[test]
    fn only_a_perry_server_that_serves_a_client_makes_served_mode() {
        assert_eq!(classify(Some(&version("perry", true))), ClientMode::Served);
        // A headless server, an old server (no field) and another service are hosted.
        assert_eq!(classify(Some(&version("perry", false))), ClientMode::Hosted);
        assert_eq!(classify(Some(&version("other", true))), ClientMode::Hosted);
        assert_eq!(classify(None), ClientMode::Hosted);
    }

    #[test]
    fn an_old_server_answer_without_web_client_is_not_served() {
        let v: VersionResponse =
            serde_json::from_str(r#"{"service":"perry","version":"0.0.1","protocol":1}"#).unwrap();
        assert_eq!(classify(Some(&v)), ClientMode::Hosted);
    }

    #[test]
    fn served_mode_adds_the_own_server_once_and_keeps_its_id() {
        let cache = MemoryCache::new();
        let first = reconcile_own_server(&cache, "https://p.test", ClientMode::Served)
            .unwrap()
            .unwrap();
        let second = reconcile_own_server(&cache, "https://p.test/", ClientMode::Served)
            .unwrap()
            .unwrap();
        assert_eq!(first, second);
        assert_eq!(cache.list_servers().unwrap().len(), 1);
        assert_eq!(cache.list_servers().unwrap()[0].name, OWN_SERVER_NAME);
    }

    #[test]
    fn a_server_that_the_user_added_by_the_same_url_becomes_the_own_server() {
        let cache = MemoryCache::new();
        let added = cache.add_server("Mine", "https://P.test").unwrap();
        let own = reconcile_own_server(&cache, "https://p.test", ClientMode::Served).unwrap();
        assert_eq!(own, Some(added.id));
        assert_eq!(cache.list_servers().unwrap().len(), 1);
    }

    #[test]
    fn hosted_mode_adds_nothing() {
        let cache = MemoryCache::new();
        assert_eq!(
            reconcile_own_server(&cache, "https://x.test", ClientMode::Hosted).unwrap(),
            None
        );
        assert!(cache.list_servers().unwrap().is_empty());
    }

    #[test]
    fn only_the_own_server_cannot_be_removed() {
        assert!(!can_remove_server(Some(ServerId(1)), ServerId(1)));
        assert!(can_remove_server(Some(ServerId(1)), ServerId(2)));
        assert!(can_remove_server(None, ServerId(1)));
    }

    async fn serve(body: &'static str, status: u16) -> String {
        let app = axum::Router::new().route(
            "/api/v1/version",
            axum::routing::get(move || async move {
                (
                    axum::http::StatusCode::from_u16(status).unwrap(),
                    [("content-type", "application/json")],
                    body,
                )
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        url
    }

    #[tokio::test]
    async fn the_mode_check_reads_the_version_of_the_origin() {
        let served = serve(
            r#"{"service":"perry","version":"0.0.1","protocol":1,"web_client":true}"#,
            200,
        )
        .await;
        assert_eq!(detect_mode(&served, &[]).await, ClientMode::Served);
        let headless = serve(
            r#"{"service":"perry","version":"0.0.1","protocol":1,"web_client":false}"#,
            200,
        )
        .await;
        assert_eq!(detect_mode(&headless, &[]).await, ClientMode::Hosted);
        // A static host answers 404, or an HTML page. Nothing listens at the last address.
        assert_eq!(
            detect_mode(&serve("nope", 404).await, &[]).await,
            ClientMode::Hosted
        );
        assert_eq!(
            detect_mode(&serve("<html>", 200).await, &[]).await,
            ClientMode::Hosted
        );
        assert_eq!(
            detect_mode("http://127.0.0.1:1", &[]).await,
            ClientMode::Hosted
        );
        // Offline: the saved list decides. A definite answer (404) beats the saved list.
        let saved = [ServerConfig {
            id: ServerId(1),
            name: "Perry".to_owned(),
            base_url: "http://127.0.0.1:1".to_owned(),
        }];
        assert_eq!(
            detect_mode("http://127.0.0.1:1", &saved).await,
            ClientMode::Served
        );
        let dead = serve("nope", 404).await;
        let saved = [ServerConfig {
            base_url: dead.clone(),
            ..saved[0].clone()
        }];
        assert_eq!(detect_mode(&dead, &saved).await, ClientMode::Hosted);
    }
}
