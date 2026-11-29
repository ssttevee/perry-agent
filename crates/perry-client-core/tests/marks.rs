//! Tests of the session marks in the store (WI-030).

mod common;

use common::*;
use perry_client_core::{Cache, Change, ClientStore, MemoryCredentials, SessionKey, SqliteCache};
use perry_protocol::SessionMarks;
use perry_protocol::client_ws::ServerMsg;
use perry_protocol::rest::PutSessionMarks;
use serde_json::json;
use std::sync::Arc;

fn marks_json(n: u64, settled: Option<u64>, seen: Option<u64>) -> serde_json::Value {
    let mut v = json!({"session_id": id(n)});
    if let Some(r) = settled {
        v["settled_rev"] = json!(r);
        v["settled_at"] = json!("2026-02-01T00:00:00Z");
    }
    if let Some(r) = seen {
        v["seen_rev"] = json!(r);
    }
    v
}

fn marks_of(n: u64, settled: Option<u64>, seen: Option<u64>) -> SessionMarks {
    serde_json::from_value(marks_json(n, settled, seen)).unwrap()
}

#[tokio::test]
async fn marks_load_with_the_sessions_and_follow_events() {
    let fake = fake_with_sessions(vec![
        session_json(10, 1, 2, "idle", "2026-03-01T00:00:00Z"),
        session_json(11, 1, 2, "idle", "2026-03-02T00:00:00Z"),
    ])
    .await;
    fake.set_marks(&id(10), marks_json(10, Some(0), None));
    let (store, cache, _) = new_store();
    let server = store.add_server("A", &fake.url(), Some("t")).await.unwrap();
    wait_until("marks", || store.session_marks(server).len() == 1).await;
    assert_eq!(
        store.marks_of(SessionKey::new(server, sid(10))),
        Some(marks_of(10, Some(0), None))
    );
    assert_eq!(store.marks_of(SessionKey::new(server, sid(11))), None);
    assert_eq!(cache.load(server).unwrap().session_marks.len(), 1);

    // A `session_marks` event updates the store and the cache.
    let mut changes = store.subscribe();
    fake.send(ServerMsg::SessionMarks {
        marks: marks_of(11, None, Some(2)),
    });
    wait_until("event", || store.session_marks(server).len() == 2).await;
    assert_eq!(
        store
            .marks_of(SessionKey::new(server, sid(11)))
            .unwrap()
            .seen_rev,
        Some(2)
    );
    assert_eq!(cache.load(server).unwrap().session_marks.len(), 2);
    use futures::StreamExt;
    let mut saw = false;
    while let Ok(Some(c)) =
        tokio::time::timeout(std::time::Duration::from_millis(200), changes.next()).await
    {
        saw |= c == Change::SessionMarks(server);
    }
    assert!(saw);

    // The marks of an unknown session are dropped.
    fake.send(ServerMsg::SessionMarks {
        marks: marks_of(99, Some(1), None),
    });
    tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    assert_eq!(store.session_marks(server).len(), 2);
}

#[tokio::test]
async fn the_command_sends_the_request_and_keeps_the_answer() {
    let fake =
        fake_with_sessions(vec![session_json(10, 1, 2, "idle", "2026-03-01T00:00:00Z")]).await;
    let (store, _, _) = new_store();
    let server = store.add_server("A", &fake.url(), Some("t")).await.unwrap();
    wait_until("sessions", || !store.server_sessions(server).is_empty()).await;
    let key = SessionKey::new(server, sid(10));
    let marks = store
        .put_session_marks(
            key,
            PutSessionMarks {
                settled: Some(true),
                seen: Some(true),
            },
        )
        .await
        .unwrap();
    assert_eq!(marks.settled_rev, Some(0));
    assert_eq!(store.marks_of(key), Some(marks));
    let puts = fake.marks_puts();
    assert_eq!(puts.len(), 1);
    assert_eq!(puts[0].0, id(10));
    assert_eq!(puts[0].1.settled, Some(true));
}

#[tokio::test]
async fn cached_marks_are_there_before_the_server_answers() {
    let cache = Arc::new(SqliteCache::open_in_memory().unwrap());
    let creds = Arc::new(MemoryCredentials::new());
    let fake =
        fake_with_sessions(vec![session_json(10, 1, 2, "idle", "2026-03-01T00:00:00Z")]).await;
    fake.set_marks(&id(10), marks_json(10, Some(0), Some(0)));
    let url = fake.url();
    let server;
    {
        let store = ClientStore::new(cache.clone(), creds.clone(), fast_options()).unwrap();
        server = store.add_server("A", &url, Some("t")).await.unwrap();
        wait_until("marks", || !store.session_marks(server).is_empty()).await;
        store.shutdown();
    }
    drop(fake);
    let store = ClientStore::new(cache, creds, fast_options()).unwrap();
    assert_eq!(
        store.marks_of(SessionKey::new(server, sid(10))),
        Some(marks_of(10, Some(0), Some(0)))
    );
    store.shutdown();
}

#[tokio::test]
async fn the_marks_of_a_removed_session_are_dropped_on_a_reload() {
    let fake = fake_with_sessions(vec![
        session_json(10, 1, 2, "idle", "2026-03-01T00:00:00Z"),
        session_json(11, 1, 2, "idle", "2026-03-02T00:00:00Z"),
    ])
    .await;
    fake.set_marks(&id(10), marks_json(10, Some(0), None));
    fake.set_marks(&id(11), marks_json(11, None, Some(0)));
    let (store, cache, _) = new_store();
    let server = store.add_server("A", &fake.url(), Some("t")).await.unwrap();
    wait_until("marks", || store.session_marks(server).len() == 2).await;
    fake.remove_session(&id(10));
    // A reconnect reloads the lists.
    fake.kick();
    wait_until("marks dropped", || store.session_marks(server).len() == 1).await;
    assert!(store.marks_of(SessionKey::new(server, sid(10))).is_none());
    // The cache write follows the memory change.
    wait_until("cache pruned", || {
        cache.load(server).unwrap().session_marks.len() == 1
    })
    .await;
}

fn versioned(n: u64, settled: Option<u64>, version: u64) -> SessionMarks {
    let mut m = marks_json(n, settled, None);
    m["version"] = json!(version);
    serde_json::from_value(m).unwrap()
}

#[tokio::test]
async fn an_older_version_never_overwrites_newer_marks() {
    let fake =
        fake_with_sessions(vec![session_json(10, 1, 2, "idle", "2026-03-01T00:00:00Z")]).await;
    let mut m = marks_json(10, Some(0), None);
    m["version"] = json!(1);
    fake.set_marks(&id(10), m);
    let (store, cache, _) = new_store();
    let server = store.add_server("A", &fake.url(), Some("t")).await.unwrap();
    wait_until("marks", || store.session_marks(server).len() == 1).await;
    let key = SessionKey::new(server, sid(10));

    // An event with version 3, then a late event with version 2 (older): the first stays.
    fake.send(ServerMsg::SessionMarks {
        marks: versioned(10, Some(5), 3),
    });
    wait_until("v3", || store.marks_of(key).is_some_and(|m| m.version == 3)).await;
    fake.send(ServerMsg::SessionMarks {
        marks: versioned(10, Some(1), 2),
    });
    tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    assert_eq!(store.marks_of(key).unwrap().settled_rev, Some(5));
    assert_eq!(cache.load(server).unwrap().session_marks[0].version, 3);

    // A reload with an older list (version 1) does not overwrite them either.
    let connections = fake.total_connections();
    fake.kick();
    wait_until("reconnect", || fake.total_connections() > connections).await;
    wait_connected(&store, server).await;
    tokio::time::sleep(std::time::Duration::from_millis(150)).await;
    assert_eq!(store.marks_of(key).unwrap().settled_rev, Some(5));

    // A list without the row (it was made before the row came) does not remove it.
    fake.remove_marks(&id(10));
    let connections = fake.total_connections();
    fake.kick();
    wait_until("reconnect 2", || fake.total_connections() > connections).await;
    wait_connected(&store, server).await;
    tokio::time::sleep(std::time::Duration::from_millis(150)).await;
    assert_eq!(store.marks_of(key).unwrap().version, 3);

    // A newer version wins, and an equal one is the same state (the last one is kept).
    fake.send(ServerMsg::SessionMarks {
        marks: versioned(10, Some(7), 4),
    });
    wait_until("v4", || {
        store
            .marks_of(key)
            .is_some_and(|m| m.settled_rev == Some(7))
    })
    .await;
}
