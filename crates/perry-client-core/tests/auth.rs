//! Tests of the desktop sign-in helper against the fake server.

mod common;

use common::*;
use perry_client_core::auth::{BrowserOpener, desktop_sign_in};
use perry_client_core::http::Api;
use perry_client_core::{ConnectionStatus, CredentialStore};
use std::time::Duration;

/// A "browser" that follows the login URL. The fake server redirects it to the loopback URL.
struct FollowLogin;

impl BrowserOpener for FollowLogin {
    fn open(&self, url: &str) -> std::io::Result<()> {
        let url = url.to_owned();
        tokio::spawn(async move {
            let _ = reqwest::get(url).await;
        });
        Ok(())
    }
}

/// A "browser" that calls the loopback URL with a wrong state.
struct WrongState;

impl BrowserOpener for WrongState {
    fn open(&self, url: &str) -> std::io::Result<()> {
        let parsed = url::Url::parse(url).unwrap();
        let redirect = parsed
            .query_pairs()
            .find(|(k, _)| k == "redirect")
            .unwrap()
            .1
            .into_owned();
        tokio::spawn(async move {
            let _ = reqwest::get(format!("{redirect}?code=one-time&state=wrong")).await;
        });
        Ok(())
    }
}

struct Silent;

impl BrowserOpener for Silent {
    fn open(&self, _url: &str) -> std::io::Result<()> {
        Ok(())
    }
}

fn api(fake: &Fake) -> Api {
    Api::new(reqwest::Client::new(), &fake.url(), None)
}

#[tokio::test]
async fn sign_in_exchanges_the_code_for_a_token() {
    let fake = Fake::start().await;
    let token = desktop_sign_in(&api(&fake), &FollowLogin, Duration::from_secs(5))
        .await
        .unwrap();
    assert_eq!(token.token, "desktop-token");
}

#[tokio::test]
async fn sign_in_rejects_a_wrong_state() {
    let fake = Fake::start().await;
    let err = desktop_sign_in(&api(&fake), &WrongState, Duration::from_secs(5))
        .await
        .unwrap_err();
    assert!(err.to_string().contains("state"), "{err}");
}

#[tokio::test]
async fn sign_in_times_out() {
    let fake = Fake::start().await;
    let err = desktop_sign_in(&api(&fake), &Silent, Duration::from_millis(100))
        .await
        .unwrap_err();
    assert!(err.to_string().contains("timeout"), "{err}");
}

#[tokio::test]
async fn store_sign_in_keeps_the_token_and_connects() {
    let fake = fake_with_sessions(vec![]).await;
    fake.require_token("desktop-token");
    let (store, _, creds) = new_store();
    let server = store.add_server("A", &fake.url(), None).await.unwrap();
    wait_until("auth", || {
        store.connection_status(server) == Some(ConnectionStatus::AuthRequired)
    })
    .await;
    store
        .sign_in(server, &FollowLogin, Duration::from_secs(5))
        .await
        .unwrap();
    wait_connected(&store, server).await;
    assert_eq!(creds.get(server).unwrap().as_deref(), Some("desktop-token"));
    store.shutdown();
}

#[tokio::test]
async fn hosted_sign_in_exchanges_the_code_with_the_verifier_and_connects() {
    let fake = fake_with_sessions(vec![]).await;
    fake.require_token("desktop-token");
    let (store, _, creds) = new_store();
    let server = store.add_server("A", &fake.url(), None).await.unwrap();
    wait_until("auth", || {
        store.connection_status(server) == Some(ConnectionStatus::AuthRequired)
    })
    .await;
    let err = store
        .finish_hosted_sign_in(server, "wrong", "verifier")
        .await
        .unwrap_err();
    assert!(err.to_string().contains("invalid_code"), "{err}");
    assert_eq!(creds.get(server).unwrap(), None);
    store
        .finish_hosted_sign_in(server, "one-time", "verifier")
        .await
        .unwrap();
    wait_connected(&store, server).await;
    assert_eq!(creds.get(server).unwrap().as_deref(), Some("desktop-token"));
    store.shutdown();
}

#[tokio::test]
async fn only_the_cookie_server_connects_without_a_token() {
    let fake = fake_with_sessions(vec![]).await;
    let other = fake_with_sessions(vec![]).await;
    let cache = std::sync::Arc::new(perry_client_core::MemoryCache::new());
    let creds = std::sync::Arc::new(perry_client_core::MemoryCredentials::new());
    let options = perry_client_core::Options {
        cookie_origin: Some(fake.url()),
        ..fast_options()
    };
    let store = perry_client_core::ClientStore::new(cache, creds, options).unwrap();
    let own = store.add_server("own", &fake.url(), None).await.unwrap();
    let foreign = store.add_server("other", &other.url(), None).await.unwrap();
    wait_connected(&store, own).await;
    wait_until("auth", || {
        store.connection_status(foreign) == Some(ConnectionStatus::AuthRequired)
    })
    .await;
    store.shutdown();
}
