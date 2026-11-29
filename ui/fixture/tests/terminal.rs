//! The fake terminal of the fixture, used through the client core.

use std::sync::Arc;
use std::time::Duration;

use perry_client_core::{
    ClientStore, ConnectionStatus, MemoryCache, MemoryCredentials, Options, SessionKey,
    TerminalEvent, TerminalKey,
};
use perry_fixture::{FixtureServer, TOKEN};
use perry_protocol::TerminalExitReason;

async fn until<T>(what: &str, mut f: impl FnMut() -> Option<T>) -> T {
    for _ in 0..200 {
        if let Some(v) = f() {
            return v;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    panic!("timeout: {what}");
}

fn text(events: &[TerminalEvent]) -> String {
    let mut out = String::new();
    for e in events {
        match e {
            TerminalEvent::Replay { data } => {
                out.clear();
                out.push_str(&String::from_utf8_lossy(data));
            }
            TerminalEvent::Output { data } => out.push_str(&String::from_utf8_lossy(data)),
            TerminalEvent::Exited { .. } => {}
        }
    }
    out
}

#[tokio::test]
async fn the_fixture_terminal_echoes_input_and_exits() {
    let server = FixtureServer::start("A", 0).await;
    let url = format!("http://{}", server.addr);
    let store = ClientStore::new(
        Arc::new(MemoryCache::new()),
        Arc::new(MemoryCredentials::new()),
        Options::default(),
    )
    .unwrap();
    let id = store.add_server("A", &url, Some(TOKEN)).await.unwrap();
    until("connected", || {
        (store.connection_status(id) == Some(ConnectionStatus::Connected)).then_some(())
    })
    .await;
    let session = until("sessions", || {
        store.server_sessions(id).first().map(|s| s.id)
    })
    .await;
    let session = SessionKey::new(id, session);

    // Limits.
    assert!(store.create_terminal(session, 1, 24).await.is_err());
    let terminal = store.create_terminal(session, 80, 24).await.unwrap();
    assert!(!terminal.exited);
    assert_eq!(store.terminals(session).await.unwrap().len(), 1);

    let key = TerminalKey::new(id, terminal.id);
    store.watch_terminal(key).unwrap();
    let mut events = Vec::new();
    until("the first prompt", || {
        events.extend(store.take_terminal_events(key));
        text(&events)
            .contains("fixture terminal\r\n$ ")
            .then_some(())
    })
    .await;
    assert!(matches!(events[0], TerminalEvent::Replay { .. }));

    store.terminal_input(key, b"hi\r").unwrap();
    until("the echo", || {
        events.extend(store.take_terminal_events(key));
        text(&events).contains("hi\r\necho: hi\r\n$ ").then_some(())
    })
    .await;

    store.terminal_input(key, b"exit\r").unwrap();
    until("the exit", || {
        events.extend(store.take_terminal_events(key));
        events
            .iter()
            .any(|e| {
                matches!(
                    e,
                    TerminalEvent::Exited {
                        code: Some(0),
                        reason: TerminalExitReason::Exited
                    }
                )
            })
            .then_some(())
    })
    .await;
    assert!(store.terminals(session).await.unwrap().is_empty());
    store.shutdown();
}

#[tokio::test]
async fn a_closed_terminal_is_gone_and_a_late_watcher_gets_the_replay() {
    let server = FixtureServer::start("A", 0).await;
    let store = ClientStore::new(
        Arc::new(MemoryCache::new()),
        Arc::new(MemoryCredentials::new()),
        Options::default(),
    )
    .unwrap();
    let url = format!("http://{}", server.addr);
    let id = store.add_server("A", &url, Some(TOKEN)).await.unwrap();
    let session = until("sessions", || {
        store.server_sessions(id).first().map(|s| s.id)
    })
    .await;
    let session = SessionKey::new(id, session);
    let terminal = store.create_terminal(session, 80, 24).await.unwrap();
    let key = TerminalKey::new(id, terminal.id);
    store.watch_terminal(key).unwrap();
    until("watching", || {
        let events = store.take_terminal_events(key);
        (!events.is_empty()).then_some(())
    })
    .await;
    store.terminal_input(key, b"abc").unwrap();
    store.unwatch_terminal(key);
    // A new watcher gets everything again as one replay.
    store.watch_terminal(key).unwrap();
    let mut events = Vec::new();
    until("replay with the typed text", || {
        events.extend(store.take_terminal_events(key));
        text(&events).contains("$ abc").then_some(())
    })
    .await;
    let closed = store.close_terminal(key).await.unwrap();
    assert!(closed.exited);
    assert!(store.terminals(session).await.unwrap().is_empty());
    store.shutdown();
}
