//! The pi queue of a session after a reload (WI-044, bug 8).

mod common;

use common::*;
use perry_client_core::SessionKey;
use perry_client_core::session::{QueuedPrompts, SyncStatus};
use serde_json::json;

fn queue_event(steering: &[&str], follow_up: &[&str]) -> serde_json::Value {
    json!({"type": "queue_update", "steering": steering, "followUp": follow_up})
}

fn queue_of(steering: &[&str], follow_up: &[&str]) -> QueuedPrompts {
    QueuedPrompts {
        steering: steering.iter().map(|s| s.to_string()).collect(),
        follow_up: follow_up.iter().map(|s| s.to_string()).collect(),
    }
}

#[tokio::test]
async fn a_reload_shows_the_queue_and_later_events_replace_it() {
    let fake = fake_with_sessions(vec![session_json(
        10,
        1,
        2,
        "running",
        "2026-03-01T00:00:00Z",
    )])
    .await;
    fake.set_epoch(sid(10), "e1");
    // The queue changed before the client loaded: the event is behind the watermark.
    fake.log_event(sid(10), 1, queue_event(&[], &["next", "then"]));
    fake.set_queue(sid(10), &[], &["next", "then"]);
    let (store, _, _) = new_store();
    let server = store.add_server("A", &fake.url(), Some("t")).await.unwrap();
    wait_until("list", || !store.server_sessions(server).is_empty()).await;
    let key = SessionKey::new(server, sid(10));
    store.open_session(key).await.unwrap();
    wait_until("live", || {
        store
            .session_view(key)
            .is_some_and(|v| v.sync == SyncStatus::Live)
    })
    .await;
    assert_eq!(
        store.session_view(key).unwrap().queue,
        queue_of(&[], &["next", "then"])
    );

    // Delivery: the next event has a shorter queue.
    fake.publish(sid(10), 2, queue_event(&[], &["then"]));
    wait_until("delivery", || {
        store.session_view(key).unwrap().queue == queue_of(&[], &["then"])
    })
    .await;

    // An empty queue clears it.
    fake.publish(sid(10), 3, queue_event(&[], &[]));
    wait_until("clear", || {
        store.session_view(key).unwrap().queue.is_empty()
    })
    .await;
    store.shutdown();
}

#[tokio::test]
async fn a_reconnect_replays_the_queue_and_a_stop_clears_it() {
    let fake = fake_with_sessions(vec![session_json(
        10,
        1,
        2,
        "running",
        "2026-03-01T00:00:00Z",
    )])
    .await;
    fake.set_epoch(sid(10), "e1");
    fake.set_queue(sid(10), &[], &[]);
    let (store, _, _) = new_store();
    let server = store.add_server("A", &fake.url(), Some("t")).await.unwrap();
    wait_until("list", || !store.server_sessions(server).is_empty()).await;
    let key = SessionKey::new(server, sid(10));
    store.open_session(key).await.unwrap();
    wait_until("live", || {
        store
            .session_view(key)
            .is_some_and(|v| v.sync == SyncStatus::Live)
    })
    .await;
    fake.publish(sid(10), 1, queue_event(&["now"], &[]));
    wait_until("enqueue", || {
        store.session_view(key).unwrap().queue == queue_of(&["now"], &[])
    })
    .await;

    // The queue changes while the connection is down. The resync replays the event.
    fake.block_ws(true);
    fake.kick();
    fake.log_event(sid(10), 2, queue_event(&["now"], &["x", "y"]));
    fake.block_ws(false);
    wait_until("replayed", || {
        store.session_view(key).unwrap().queue == queue_of(&["now"], &["x", "y"])
    })
    .await;

    // The pi process stopped: its queue is gone.
    fake.publish(
        sid(10),
        3,
        json!({"type": "perry_session_stopped", "reason": "exited"}),
    );
    wait_until("stopped", || {
        store.session_view(key).unwrap().queue.is_empty()
    })
    .await;
    store.shutdown();
}
