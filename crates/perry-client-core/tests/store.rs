//! Tests of the store against in-process fake servers.

mod common;

use common::*;
use futures::StreamExt;
use perry_client_core::session::{Block, Message, SyncStatus};
use perry_client_core::{
    Cache, Change, ClientStore, ConnectionStatus, CredentialStore, MemoryCredentials,
    SessionFilter, SessionKey, SqliteCache,
};
use perry_protocol::client_ws::{ClientMsg, ServerMsg};
use perry_protocol::rest::{CreateSessionRequest, UiResponse};
use perry_protocol::{PromptBehavior, SessionMode};
use serde_json::json;
use std::sync::Arc;

#[tokio::test]
async fn two_servers_at_the_same_time() {
    // Both servers have a session with the same ID. The key is (server, id).
    let a = fake_with_sessions(vec![
        session_json(10, 1, 2, "idle", "2026-03-01T00:00:00Z"),
        session_json(11, 1, 2, "running", "2026-05-01T00:00:00Z"),
    ])
    .await;
    let b = fake_with_sessions(vec![
        session_json(10, 1, 2, "idle", "2026-04-01T00:00:00Z"),
        session_json(12, 1, 2, "waiting_ui", "2026-02-01T00:00:00Z"),
    ])
    .await;
    let (store, _, _) = new_store();
    let sa = store.add_server("A", &a.url(), Some("t")).await.unwrap();
    let sb = store.add_server("B", &b.url(), Some("t")).await.unwrap();
    wait_connected(&store, sa).await;
    wait_connected(&store, sb).await;
    wait_until("lists", || {
        store.sessions(SessionFilter::default()).len() == 4
    })
    .await;

    let merged = store.sessions(SessionFilter::default());
    let order: Vec<_> = merged.iter().map(|m| (m.server, m.session.id)).collect();
    assert_eq!(
        order,
        [(sa, sid(11)), (sb, sid(10)), (sa, sid(10)), (sb, sid(12))]
    );
    let active = store.sessions(SessionFilter {
        active_only: true,
        ..Default::default()
    });
    assert_eq!(active.len(), 2);
    assert_eq!(store.workspaces(sa).len(), 1);
    assert_eq!(store.projects(sb).len(), 1);
    assert_eq!(store.servers().len(), 2);
    assert_eq!(a.open_connections(), 1);
    assert_eq!(b.open_connections(), 1);
    store.shutdown();
}

#[tokio::test]
async fn open_session_loads_entries_and_follows_live_events() {
    let fake =
        fake_with_sessions(vec![session_json(10, 1, 2, "idle", "2026-03-01T00:00:00Z")]).await;
    fake.set_entries(
        sid(10),
        vec![user_message(1.0, "hi"), user_message(2.0, "there")],
    );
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
    assert_eq!(store.session_view(key).unwrap().messages.len(), 2);

    fake.publish(sid(10), 1, json!({"type": "agent_start"}));
    fake.publish(
        sid(10),
        2,
        json!({"type": "message_update", "assistantMessageEvent": {"type": "text_delta", "delta": "Hel"}}),
    );
    fake.publish(
        sid(10),
        3,
        json!({"type": "message_update", "assistantMessageEvent": {"type": "text_delta", "delta": "lo"}}),
    );
    wait_until("streaming", || {
        store.session_view(key).and_then(|v| v.streaming)
            == Some(vec![Block::Text {
                text: "Hello".into(),
            }])
    })
    .await;
    // An event of an unknown type is kept and does not stop the stream.
    fake.publish(sid(10), 4, json!({"type": "future_event"}));
    fake.publish(sid(10), 5, message_end(9.0, "Hello"));
    wait_until("message end", || {
        store.session_view(key).is_some_and(|v| v.last_seq == 5)
    })
    .await;
    let view = store.session_view(key).unwrap();
    assert!(view.running);
    assert!(view.streaming.is_none());
    assert_eq!(view.unknown_events.len(), 1);
    assert!(matches!(
        view.messages.last(),
        Some(Message::Assistant { .. })
    ));
    store.shutdown();
}

#[tokio::test]
async fn a_hole_triggers_a_resync_and_events_stay_in_order() {
    let fake =
        fake_with_sessions(vec![session_json(10, 1, 2, "idle", "2026-03-01T00:00:00Z")]).await;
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
    // Event 1 is only in the log. Event 2 arrives first and leaves a hole.
    fake.log_event(sid(10), 1, message_end(1.0, "one"));
    fake.publish(sid(10), 2, message_end(2.0, "two"));
    wait_until("both", || {
        store.session_view(key).is_some_and(|v| v.last_seq == 2)
    })
    .await;
    let texts: Vec<_> = store
        .session_view(key)
        .unwrap()
        .messages
        .iter()
        .filter_map(|m| match m {
            Message::Assistant { timestamp, .. } => Some(*timestamp),
            _ => None,
        })
        .collect();
    assert_eq!(texts, [1.0, 2.0]);
    let resyncs = fake
        .client_msgs()
        .iter()
        .filter(|m| matches!(m, ClientMsg::Resync { .. }))
        .count();
    assert_eq!(resyncs, 2, "one resync at open and one for the hole");
    store.shutdown();
}

#[tokio::test]
async fn reconnect_replays_the_missed_events() {
    let fake =
        fake_with_sessions(vec![session_json(10, 1, 2, "idle", "2026-03-01T00:00:00Z")]).await;
    let (store, _, _) = new_store();
    let mut changes = store.subscribe();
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
    for seq in 1..=3 {
        fake.publish(sid(10), seq, message_end(seq as f64, "x"));
    }
    wait_until("3", || {
        store.session_view(key).is_some_and(|v| v.last_seq == 3)
    })
    .await;

    fake.block_ws(true);
    fake.kick();
    wait_until("disconnected", || {
        matches!(
            store.connection_status(server),
            Some(ConnectionStatus::Disconnected { .. })
        )
    })
    .await;
    // The server gets two events while the client is away.
    fake.log_event(sid(10), 4, message_end(4.0, "x"));
    fake.log_event(sid(10), 5, message_end(5.0, "x"));
    fake.block_ws(false);
    wait_until("5", || {
        store.session_view(key).is_some_and(|v| v.last_seq == 5)
    })
    .await;
    wait_connected(&store, server).await;

    let view = store.session_view(key).unwrap();
    assert_eq!(view.messages.len(), 5);
    assert_eq!(view.sync, SyncStatus::Live);
    assert_eq!(fake.total_connections(), 2);
    // The client asked for the events after seq 3.
    assert!(
        fake.client_msgs()
            .iter()
            .any(|m| matches!(m, ClientMsg::Resync { last_seq: 3, .. }))
    );
    // The client saw the connection state change.
    let mut saw_disconnect = false;
    while let Ok(c) = changes.try_recv() {
        saw_disconnect |= c == Change::Connection(server);
    }
    assert!(saw_disconnect);
    // Live events continue after the replay.
    fake.publish(sid(10), 6, message_end(6.0, "x"));
    wait_until("6", || {
        store.session_view(key).is_some_and(|v| v.last_seq == 6)
    })
    .await;
    store.shutdown();
}

#[tokio::test]
async fn a_gap_reloads_the_entries() {
    let fake =
        fake_with_sessions(vec![session_json(10, 1, 2, "idle", "2026-03-01T00:00:00Z")]).await;
    fake.set_entries(sid(10), vec![user_message(1.0, "old")]);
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
    fake.publish(sid(10), 1, message_end(1.5, "a"));
    fake.publish(sid(10), 2, message_end(2.5, "b"));
    wait_until("2", || {
        store.session_view(key).is_some_and(|v| v.last_seq == 2)
    })
    .await;

    fake.block_ws(true);
    fake.kick();
    wait_until("disconnected", || {
        matches!(
            store.connection_status(server),
            Some(ConnectionStatus::Disconnected { .. })
        )
    })
    .await;
    // The ring buffer now starts at seq 10. The durable entries have the content before it.
    fake.clear_events(sid(10));
    fake.log_event(sid(10), 10, message_end(10.0, "c"));
    fake.log_event(sid(10), 11, message_end(11.0, "d"));
    fake.set_entries(
        sid(10),
        vec![
            user_message(1.0, "old"),
            user_message(3.0, "new"),
            json!({"type": "message", "message": {"role": "assistant", "content": [{"type": "text", "text": "d"}],
                   "model": "m", "stopReason": "stop", "timestamp": 11.0}}),
        ],
    );
    fake.block_ws(false);
    wait_until("watermark", || {
        store.session_view(key).is_some_and(|v| v.last_seq == 11)
    })
    .await;
    wait_until("live again", || {
        store
            .session_view(key)
            .is_some_and(|v| v.sync == SyncStatus::Live)
    })
    .await;
    // The view comes from the entries. Events before the watermark did not apply again.
    assert_eq!(store.session_view(key).unwrap().messages.len(), 3);
    fake.publish(sid(10), 12, message_end(12.0, "e"));
    wait_until("12", || {
        store.session_view(key).is_some_and(|v| v.last_seq == 12)
    })
    .await;
    assert_eq!(store.session_view(key).unwrap().messages.len(), 4);
    store.shutdown();
}

async fn open_live(fake: &Fake, store: &ClientStore) -> (perry_client_core::ServerId, SessionKey) {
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
    (server, key)
}

/// A runner restart gives the session a new epoch. The client reloads and shows the new events.
/// The server sends no `last_seq` that the client could mistake for a guess: the epoch tells.
#[tokio::test]
async fn a_restarted_runner_gives_a_new_epoch_and_the_client_reloads() {
    let fake =
        fake_with_sessions(vec![session_json(10, 1, 2, "idle", "2026-03-01T00:00:00Z")]).await;
    fake.set_epoch(sid(10), "a");
    let (store, _, _) = new_store();
    let (server, key) = open_live(&fake, &store).await;
    for seq in 1..=5 {
        fake.publish(sid(10), seq, message_end(seq as f64, "x"));
    }
    wait_until("5", || {
        store.session_view(key).is_some_and(|v| v.last_seq == 5)
    })
    .await;
    fake.block_ws(true);
    fake.kick();
    wait_until("disconnected", || {
        matches!(
            store.connection_status(server),
            Some(ConnectionStatus::Disconnected { .. })
        )
    })
    .await;
    // The runner restarted. Sequence numbers start again at 1, in a new epoch.
    fake.clear_events(sid(10));
    fake.set_epoch(sid(10), "b");
    fake.log_event(sid(10), 1, message_end(101.0, "y"));
    fake.log_event(sid(10), 2, message_end(102.0, "y"));
    fake.set_entries(sid(10), vec![user_message(100.0, "after restart")]);
    fake.block_ws(false);
    wait_until("reload", || {
        store
            .session_view(key)
            .is_some_and(|v| v.last_seq == 2 && v.sync == SyncStatus::Live)
    })
    .await;
    // The view comes from the new entries. The resync of the new epoch replays its two events
    // (the entries of this fake do not hold them), so they show too.
    assert_eq!(store.session_view(key).unwrap().messages.len(), 3);
    // The client asked with the old epoch, and then with the new one. The second resync can
    // come a little after the view is live, so wait for it.
    let resyncs = || -> Vec<_> {
        fake.client_msgs()
            .into_iter()
            .filter_map(|m| match m {
                ClientMsg::Resync {
                    last_seq, epoch, ..
                } => Some((last_seq, epoch)),
                _ => None,
            })
            .collect()
    };
    wait_until("resync with the new epoch", || {
        resyncs().contains(&(0, Some("b".to_owned())))
    })
    .await;
    assert!(
        resyncs().contains(&(5, Some("a".to_owned()))),
        "{:?}",
        resyncs()
    );
    fake.publish(sid(10), 3, message_end(103.0, "y"));
    wait_until("3", || {
        store.session_view(key).is_some_and(|v| v.last_seq == 3)
    })
    .await;
    assert_eq!(store.session_view(key).unwrap().messages.len(), 4);
    store.shutdown();
}

/// The runner restarts and the browser stays connected (WI-118). The server sends a `gap`,
/// and then answers the resync with a gap and no epoch (the runner does not know the
/// session). The client loads the entries again. Then the events of the new run (a new
/// epoch, a tool call) show without a reload of the page.
#[tokio::test]
async fn an_open_session_follows_the_new_turn_after_the_runner_lost_it() {
    let fake = fake_with_sessions(vec![session_json(
        10,
        1,
        2,
        "running",
        "2026-03-01T00:00:00Z",
    )])
    .await;
    fake.set_epoch(sid(10), "a");
    let (store, _, _) = new_store();
    let (_server, key) = open_live(&fake, &store).await;
    for seq in 1..=3 {
        fake.publish(sid(10), seq, message_end(seq as f64, "x"));
    }
    wait_until("3", || {
        store.session_view(key).is_some_and(|v| v.last_seq == 3)
    })
    .await;
    // The workspace container restarted. The runner has no session and no events.
    fake.clear_events(sid(10));
    fake.set_resync_unknown(true);
    fake.set_entries(sid(10), vec![user_message(100.0, "before the stop")]);
    fake.send(perry_protocol::client_ws::ServerMsg::Gap {
        session_id: sid(10),
    });
    wait_until("entries reloaded", || {
        store
            .session_view(key)
            .is_some_and(|v| v.messages.len() == 1 && v.sync == SyncStatus::Live)
    })
    .await;
    // The continue prompt starts pi again. The new run has a new epoch and `seq` 1.
    fake.set_resync_unknown(false);
    fake.set_epoch(sid(10), "b");
    fake.set_entries(
        sid(10),
        vec![
            user_message(100.0, "before the stop"),
            user_message(101.0, "continue"),
        ],
    );
    fake.publish(sid(10), 1, message_end(102.0, "y"));
    wait_until("the new turn shows", || {
        store
            .session_view(key)
            .is_some_and(|v| v.messages.len() >= 2 && v.sync == SyncStatus::Live)
    })
    .await;
    fake.publish(sid(10), 2, message_end(103.0, "z"));
    wait_until("the live event of the new epoch", || {
        store.session_view(key).is_some_and(|v| v.last_seq == 2)
    })
    .await;
    store.shutdown();
}

/// The runner restarts while the connection stays. A live event shows the new epoch.
#[tokio::test]
async fn a_live_event_of_a_new_epoch_reloads_and_late_old_events_are_ignored() {
    let fake =
        fake_with_sessions(vec![session_json(10, 1, 2, "idle", "2026-03-01T00:00:00Z")]).await;
    fake.set_epoch(sid(10), "a");
    let (store, _, _) = new_store();
    let (_, key) = open_live(&fake, &store).await;
    for seq in 1..=4 {
        fake.publish(sid(10), seq, message_end(seq as f64, "x"));
    }
    wait_until("4", || {
        store.session_view(key).is_some_and(|v| v.last_seq == 4)
    })
    .await;

    // New epoch, low `seq`. The event is not a duplicate. The client reloads the entries.
    fake.clear_events(sid(10));
    fake.set_epoch(sid(10), "b");
    // The entries include the events up to the watermark (seq 1).
    fake.set_entries(
        sid(10),
        vec![
            user_message(100.0, "fresh"),
            json!({"type": "message", "message": {"role": "assistant",
                "content": [{"type": "text", "text": "y"}], "model": "m",
                "stopReason": "stop", "timestamp": 101.0}}),
        ],
    );
    fake.log_event(sid(10), 1, message_end(101.0, "y"));
    fake.send_event(sid(10), 1, message_end(101.0, "y"));
    wait_until("reload", || {
        store.session_view(key).is_some_and(|v| {
            v.sync == SyncStatus::Live && v.last_seq == 1 && !v.messages.is_empty()
        })
    })
    .await;
    // The entries replace the old view. The event of the new epoch is in them already.
    let view = store.session_view(key).unwrap();
    assert_eq!(view.messages.len(), 2, "{view:?}");
    fake.publish(sid(10), 2, message_end(102.0, "y"));
    wait_until("2", || {
        store.session_view(key).is_some_and(|v| v.last_seq == 2)
    })
    .await;
    let resyncs_before = fake.client_msgs().len();

    // A late event of the old epoch does not change anything and does not start a reload.
    fake.send(ServerMsg::SessionEvent {
        session_id: sid(10),
        epoch: Some("a".to_owned()),
        seq: 5,
        event: message_end(5.0, "late"),
    });
    fake.publish(sid(10), 3, message_end(103.0, "y"));
    wait_until("3", || {
        store.session_view(key).is_some_and(|v| v.last_seq == 3)
    })
    .await;
    assert_eq!(fake.client_msgs().len(), resyncs_before);
    assert_eq!(store.session_view(key).unwrap().messages.len(), 4);
    store.shutdown();
}

/// Events that wait for a missing one in the old epoch must not apply in the new epoch.
#[tokio::test]
async fn buffered_events_of_an_old_epoch_do_not_leak_into_the_new_one() {
    let fake =
        fake_with_sessions(vec![session_json(10, 1, 2, "idle", "2026-03-01T00:00:00Z")]).await;
    fake.set_epoch(sid(10), "a");
    let (store, _, _) = new_store();
    let (_, key) = open_live(&fake, &store).await;
    fake.publish(sid(10), 1, message_end(1.0, "one"));
    wait_until("1", || {
        store.session_view(key).is_some_and(|v| v.last_seq == 1)
    })
    .await;
    // A hole in epoch a: seq 5 waits for 2..4. The log does not have them, so it stays.
    fake.send_event(sid(10), 5, message_end(5.0, "stale5"));
    tokio::time::sleep(std::time::Duration::from_millis(150)).await;

    // The runner restarts: epoch b, `seq` starts again.
    fake.clear_events(sid(10));
    fake.set_epoch(sid(10), "b");
    fake.set_entries(sid(10), vec![user_message(100.0, "fresh")]);
    fake.log_event(sid(10), 1, message_end(101.0, "b1"));
    fake.set_entries(
        sid(10),
        vec![
            user_message(100.0, "fresh"),
            json!({"type": "message", "message": {"role": "assistant",
                "content": [{"type": "text", "text": "b1"}], "model": "m",
                "stopReason": "stop", "timestamp": 101.0}}),
        ],
    );
    fake.send_event(sid(10), 1, message_end(101.0, "b1"));
    wait_until("reload", || {
        store
            .session_view(key)
            .is_some_and(|v| v.sync == SyncStatus::Live && v.last_seq == 1)
    })
    .await;
    // Let the resync after the reload end, so that live events do not race with its result.
    wait_until("resync in b", || {
        fake.client_msgs()
            .iter()
            .any(|m| matches!(m, ClientMsg::Resync { last_seq: 0, epoch: Some(e), .. } if e == "b"))
    })
    .await;
    tokio::time::sleep(std::time::Duration::from_millis(200)).await;
    for seq in 2..=6 {
        fake.publish(
            sid(10),
            seq,
            message_end(100.0 + seq as f64, &format!("b{seq}")),
        );
    }
    wait_until("6", || {
        store.session_view(key).is_some_and(|v| v.last_seq == 6)
    })
    .await;
    let view = store.session_view(key).unwrap();
    let text = format!("{:?}", view.messages);
    assert!(!text.contains("stale5"), "{text}");
    // fresh, b1 (from the entries), then b2..b6.
    assert_eq!(view.messages.len(), 7, "{text}");
    store.shutdown();
}

/// The server tells the client that it dropped events. The client resyncs from its position.
#[tokio::test]
async fn a_gap_message_makes_the_client_resync() {
    let fake =
        fake_with_sessions(vec![session_json(10, 1, 2, "idle", "2026-03-01T00:00:00Z")]).await;
    fake.set_epoch(sid(10), "a");
    let (store, _, _) = new_store();
    let (_, key) = open_live(&fake, &store).await;
    fake.publish(sid(10), 1, message_end(1.0, "x"));
    wait_until("1", || {
        store.session_view(key).is_some_and(|v| v.last_seq == 1)
    })
    .await;
    // Two events are lost for this client. Only the log has them.
    fake.log_event(sid(10), 2, message_end(2.0, "x"));
    fake.log_event(sid(10), 3, message_end(3.0, "x"));
    fake.send(ServerMsg::Gap {
        session_id: sid(10),
    });
    wait_until("3", || {
        store
            .session_view(key)
            .is_some_and(|v| v.last_seq == 3 && v.sync == SyncStatus::Live)
    })
    .await;
    assert_eq!(store.session_view(key).unwrap().messages.len(), 3);
    assert!(fake.client_msgs().iter().any(|m| matches!(
        m,
        ClientMsg::Resync { last_seq: 1, epoch: Some(e), .. } if e == "a"
    )));
    store.shutdown();
}

/// The server sends the open UI requests with a subscription. A reconnect does not double them,
/// and a request that ended while the client was away does not stay.
#[tokio::test]
async fn open_ui_requests_come_again_after_a_reconnect_without_doubles() {
    let fake = fake_with_sessions(vec![session_json(
        10,
        1,
        2,
        "waiting_ui",
        "2026-03-01T00:00:00Z",
    )])
    .await;
    fake.add_pending_ui(sid(10), json!({"id": "r1", "method": "confirm"}));
    let (store, _, _) = new_store();
    let (server, key) = open_live(&fake, &store).await;
    wait_until("one request", || store.ui_requests(key).len() == 1).await;

    // A live copy of the same request (the server may send it twice) stays one.
    fake.send(ServerMsg::UiRequest {
        session_id: sid(10),
        request: json!({"id": "r1", "method": "confirm"}),
    });
    fake.send(ServerMsg::Pong);
    tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    assert_eq!(store.ui_requests(key).len(), 1);

    // A reconnect: the server sends it again with the subscription. Still one.
    fake.kick();
    wait_until("second connection", || fake.total_connections() >= 2).await;
    wait_connected(&store, server).await;
    tokio::time::sleep(std::time::Duration::from_millis(200)).await;
    assert_eq!(store.ui_requests(key).len(), 1);

    // The request ends while the client is away. The next subscription does not bring it.
    fake.block_ws(true);
    fake.kick();
    wait_until("disconnected", || {
        matches!(
            store.connection_status(server),
            Some(ConnectionStatus::Disconnected { .. })
        )
    })
    .await;
    fake.clear_pending_ui(sid(10));
    fake.block_ws(false);
    wait_until("gone", || store.ui_requests(key).is_empty()).await;
    store.shutdown();
}

#[tokio::test]
async fn commands_reach_the_server() {
    let fake =
        fake_with_sessions(vec![session_json(10, 1, 2, "idle", "2026-03-01T00:00:00Z")]).await;
    let (store, _, _) = new_store();
    let server = store.add_server("A", &fake.url(), Some("t")).await.unwrap();
    wait_until("list", || !store.server_sessions(server).is_empty()).await;
    let key = SessionKey::new(server, sid(10));

    store
        .send_prompt(key, "do it", PromptBehavior::FollowUp, vec![])
        .await
        .unwrap();
    assert_eq!(fake.prompts()[0].1.text, "do it");
    assert_eq!(fake.prompts()[0].1.behavior, PromptBehavior::FollowUp);

    let session = store
        .create_session(
            server,
            id(2).parse().unwrap(),
            CreateSessionRequest {
                mode: SessionMode::Worktree,
                base_branch: None,
                title: Some("new".into()),
                model: None,
                prompt: None,
                links: vec![],
                thinking: None,
                client_request_id: None,
                attachments: vec![],
                private: false,
            },
        )
        .await
        .unwrap();
    assert_eq!(fake.created().len(), 1);
    assert!(
        store
            .server_sessions(server)
            .iter()
            .any(|s| s.id == session.session.id)
    );

    // A chat has no project. It goes into the list.
    let chat = store
        .create_chat(
            server,
            id(1).parse().unwrap(),
            perry_protocol::rest::CreateChatRequest {
                prompt: Some("hi".into()),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(chat.session.project_id, None);
    assert_eq!(fake.chats()[0].0, id(1));
    assert!(
        store
            .server_sessions(server)
            .iter()
            .any(|s| s.id == chat.session.id && s.project_id.is_none())
    );

    // The first commit repair returns the `created` flag of the server.
    assert!(
        store
            .initial_commit(server, id(2).parse().unwrap())
            .await
            .unwrap()
    );

    // A UI request arrives, and the answer removes it.
    store.open_session(key).await.unwrap();
    wait_until("live", || {
        store
            .session_view(key)
            .is_some_and(|v| v.sync == SyncStatus::Live)
    })
    .await;
    fake.send(ServerMsg::UiRequest {
        session_id: sid(10),
        request: json!({"type": "extension_ui_request", "id": "r1", "method": "confirm"}),
    });
    wait_until("ui request", || store.ui_requests(key).len() == 1).await;
    store
        .answer_ui_request(
            key,
            "r1",
            UiResponse {
                confirmed: Some(true),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(fake.ui_responses()[0].1.request_id, "r1");
    assert!(store.ui_requests(key).is_empty());

    // A server push updates the session list.
    let mut updated = session_of(&session_json(10, 1, 2, "running", "2026-09-01T00:00:00Z"));
    updated.title = Some("renamed".into());
    fake.send(ServerMsg::SessionUpdated { session: updated });
    wait_until("update", || {
        store
            .server_sessions(server)
            .iter()
            .any(|s| s.title.as_deref() == Some("renamed"))
    })
    .await;
    store.shutdown();
}

#[tokio::test]
async fn remove_server_stops_the_actor_and_deletes_data() {
    let a = fake_with_sessions(vec![session_json(10, 1, 2, "idle", "2026-03-01T00:00:00Z")]).await;
    let b = fake_with_sessions(vec![session_json(11, 1, 2, "idle", "2026-03-01T00:00:00Z")]).await;
    let (store, cache, creds) = new_store();
    let sa = store.add_server("A", &a.url(), Some("ta")).await.unwrap();
    let sb = store.add_server("B", &b.url(), Some("tb")).await.unwrap();
    wait_until("lists", || {
        store.sessions(SessionFilter::default()).len() == 2
    })
    .await;
    wait_until("conns", || {
        a.open_connections() == 1 && b.open_connections() == 1
    })
    .await;

    store.remove_server(sa).await.unwrap();
    wait_until("closed", || a.open_connections() == 0).await;
    assert!(cache.load(sa).is_err());
    assert_eq!(creds.get(sa).unwrap(), None);
    assert_eq!(creds.get(sb).unwrap().as_deref(), Some("tb"));
    assert_eq!(store.servers().len(), 1);
    assert_eq!(store.sessions(SessionFilter::default()).len(), 1);
    assert_eq!(b.open_connections(), 1);
    assert!(store.remove_server(sa).await.is_err());
    store.shutdown();
}

#[tokio::test]
async fn a_missing_or_bad_token_waits_for_sign_in() {
    let fake =
        fake_with_sessions(vec![session_json(10, 1, 2, "idle", "2026-03-01T00:00:00Z")]).await;
    fake.require_token("secret");
    let (store, _, creds) = new_store();
    let none = store
        .add_server("no token", &fake.url(), None)
        .await
        .unwrap();
    let bad = store
        .add_server("bad token", &fake.url(), Some("wrong"))
        .await
        .unwrap();
    wait_until("auth", || {
        store.connection_status(none) == Some(ConnectionStatus::AuthRequired)
            && store.connection_status(bad) == Some(ConnectionStatus::AuthRequired)
    })
    .await;
    store.set_token(bad, "secret").unwrap();
    wait_connected(&store, bad).await;
    assert_eq!(creds.get(bad).unwrap().as_deref(), Some("secret"));
    // Sign out forgets the token and waits for a new sign-in.
    store.sign_out(bad).unwrap();
    wait_until("signed out", || {
        store.connection_status(bad) == Some(ConnectionStatus::AuthRequired)
    })
    .await;
    assert_eq!(creds.get(bad).unwrap(), None);
    store.set_token(bad, "secret").unwrap();
    wait_connected(&store, bad).await;
    wait_until("list", || !store.server_sessions(bad).is_empty()).await;
    assert_eq!(
        store.connection_status(none),
        Some(ConnectionStatus::AuthRequired)
    );
    store.shutdown();
}

#[tokio::test]
async fn the_ui_opens_from_the_cache_while_the_server_is_away() {
    let cache = Arc::new(SqliteCache::open_in_memory().unwrap());
    let creds = Arc::new(MemoryCredentials::new());
    let fake =
        fake_with_sessions(vec![session_json(10, 1, 2, "idle", "2026-03-01T00:00:00Z")]).await;
    fake.set_entries(sid(10), vec![user_message(1.0, "cached hello")]);
    let url = fake.url();
    let key;
    {
        let store = ClientStore::new(cache.clone(), creds.clone(), fast_options()).unwrap();
        let server = store.add_server("A", &url, Some("t")).await.unwrap();
        wait_until("list", || !store.server_sessions(server).is_empty()).await;
        key = SessionKey::new(server, sid(10));
        store.open_session(key).await.unwrap();
        wait_until("entries cached", || {
            !cache.load_entries(server, sid(10)).unwrap().is_empty()
        })
        .await;
        store.shutdown();
    }
    drop(fake);

    // A new store starts with the server away. The data is there at once.
    let store = ClientStore::new(cache.clone(), creds.clone(), fast_options()).unwrap();
    let merged = store.sessions(SessionFilter::default());
    assert_eq!(merged.len(), 1);
    assert_eq!(store.workspaces(key.server).len(), 1);
    assert_eq!(store.projects(key.server).len(), 1);
    store.open_session(key).await.unwrap();
    let view = store.session_view(key).unwrap();
    assert_eq!(view.sync, SyncStatus::Cached);
    assert!(matches!(&view.messages[0], Message::User { text, .. } if text == "cached hello"));
    wait_until("disconnected", || {
        matches!(
            store.connection_status(key.server),
            Some(ConnectionStatus::Disconnected { .. })
        )
    })
    .await;
    store.shutdown();
}

#[tokio::test]
async fn new_workspace_pushes_are_subscribed() {
    let fake = fake_with_sessions(vec![]).await;
    let (store, _, _) = new_store();
    let server = store.add_server("A", &fake.url(), Some("t")).await.unwrap();
    wait_connected(&store, server).await;
    wait_until("ws", || store.workspaces(server).len() == 1).await;
    fake.add_workspace(workspace_json(3, "work"));
    fake.add_project(project_json(4, 3, "other"));
    fake.send(ServerMsg::WorkspaceUpdated {
        workspace: serde_json::from_value(workspace_json(3, "work")).unwrap(),
    });
    wait_until("new workspace", || {
        store.workspaces(server).len() == 2 && store.projects(server).len() == 2
    })
    .await;
    assert!(fake.client_msgs().iter().any(|m| matches!(
        m,
        ClientMsg::Subscribe { topics } if topics.iter().any(|t| t.to_string() == format!("workspace:{}", id(3)))
    )));
    store.shutdown();
}

#[tokio::test]
async fn a_new_workspace_shows_at_once_and_gets_its_updates() {
    let fake = fake_with_sessions(vec![]).await;
    let (store, _, _) = new_store();
    let server = store.add_server("A", &fake.url(), Some("t")).await.unwrap();
    wait_connected(&store, server).await;
    wait_until("ws", || store.workspaces(server).len() == 1).await;
    let made = store
        .create_workspace(
            server,
            perry_protocol::rest::CreateWorkspaceRequest {
                slug: "docs".into(),
                name: "Docs".into(),
                runner_image: None,
                owner_id: None,
            },
        )
        .await
        .unwrap();
    // The call returns with the workspace in the store.
    assert_eq!(store.workspaces(server).len(), 2);
    assert!(store.workspaces(server).iter().any(|w| w.id == made.id));
    // The actor subscribes to the new workspace topic.
    let topic = format!("workspace:{}", made.id);
    wait_until("subscribe", || {
        fake.client_msgs().iter().any(|m| {
            matches!(
                m,
                ClientMsg::Subscribe { topics } if topics.iter().any(|t| t.to_string() == topic)
            )
        })
    })
    .await;
    // A push for the workspace changes the store.
    let mut pushed = workspace_json(100 + 1, "Docs 2");
    pushed["id"] = serde_json::json!(made.id.to_string());
    fake.send(ServerMsg::WorkspaceUpdated {
        workspace: serde_json::from_value(pushed).unwrap(),
    });
    wait_until("push", || {
        store
            .workspaces(server)
            .iter()
            .any(|w| w.id == made.id && w.name == "Docs 2")
    })
    .await;
    // A rename and an archive change the cached item.
    let renamed = store
        .update_workspace(
            server,
            made.id,
            perry_protocol::rest::UpdateWorkspaceRequest {
                name: Some("Manuals".into()),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(renamed.name, "Manuals");
    let archived = store.archive_workspace(server, made.id).await.unwrap();
    assert!(archived.archived_at.is_some());
    let cached = store.workspaces(server);
    let item = cached.iter().find(|w| w.id == made.id).unwrap();
    assert_eq!(item.name, "Manuals");
    assert!(item.archived_at.is_some());
    store.shutdown();
}

#[tokio::test]
async fn changes_are_sent_to_subscribers() {
    let fake =
        fake_with_sessions(vec![session_json(10, 1, 2, "idle", "2026-03-01T00:00:00Z")]).await;
    let (store, _, _) = new_store();
    let mut rx = store.subscribe();
    let server = store.add_server("A", &fake.url(), Some("t")).await.unwrap();
    assert_eq!(rx.next().await, Some(Change::Servers));
    let mut saw = Vec::new();
    while !saw.contains(&Change::Sessions(server)) {
        saw.push(rx.next().await.unwrap());
    }
    assert!(saw.contains(&Change::Connection(server)));
    assert!(saw.contains(&Change::Workspaces(server)));
    store.shutdown();
}

#[tokio::test]
async fn a_link_change_event_and_a_workspace_update_tell_the_subscribers() {
    let fake = fake_with_sessions(vec![]).await;
    let (store, _, _) = new_store();
    let server = store.add_server("A", &fake.url(), Some("t")).await.unwrap();
    wait_connected(&store, server).await;
    wait_until("ws", || store.workspaces(server).len() == 1).await;
    let mut rx = store.subscribe();
    let other: perry_protocol::WorkspaceId = format!("018f6b2e-7c3a-7b1e-8a4d-{:012x}", 77)
        .parse()
        .unwrap();
    fake.send(ServerMsg::WorkspaceLinksChanged {
        workspace_id: other,
    });
    loop {
        if rx.next().await.unwrap() == Change::WorkspaceLinks(server, other) {
            break;
        }
    }
    // An update of a known workspace also tells the subscribers (an older server sends this).
    let known = store.workspaces(server)[0].clone();
    fake.send(ServerMsg::WorkspaceUpdated {
        workspace: known.clone(),
    });
    loop {
        if rx.next().await.unwrap() == Change::WorkspaceLinks(server, known.id) {
            break;
        }
    }
    store.shutdown();
}

#[tokio::test]
async fn a_failed_reload_is_tried_again_and_never_shows_live() {
    let fake =
        fake_with_sessions(vec![session_json(10, 1, 2, "idle", "2026-03-01T00:00:00Z")]).await;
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
    fake.publish(sid(10), 1, message_end(1.0, "a"));
    wait_until("1", || {
        store.session_view(key).is_some_and(|v| v.last_seq == 1)
    })
    .await;

    fake.block_ws(true);
    fake.kick();
    wait_until("disconnected", || {
        matches!(
            store.connection_status(server),
            Some(ConnectionStatus::Disconnected { .. })
        )
    })
    .await;
    // A gap, and the entries request fails.
    fake.clear_events(sid(10));
    fake.log_event(sid(10), 10, message_end(10.0, "c"));
    fake.set_entries(
        sid(10),
        vec![user_message(1.0, "from entries"), user_message(2.0, "more")],
    );
    fake.fail_entries(true);
    fake.block_ws(false);
    wait_until("needs sync", || {
        store
            .session_view(key)
            .is_some_and(|v| v.sync == SyncStatus::NeedsSync)
    })
    .await;
    // A reconnect with working entries must reload them. A replay alone is not enough.
    fake.fail_entries(false);
    wait_until("recovered", || {
        store.session_view(key).is_some_and(|v| {
            v.sync == SyncStatus::Live && v.last_seq == 10 && v.messages.len() == 2
        })
    })
    .await;
    store.shutdown();
}

#[tokio::test]
async fn abort_model_rename_and_archive_reach_the_server() {
    let fake = fake_with_sessions(vec![session_json(
        10,
        1,
        2,
        "running",
        "2026-03-01T00:00:00Z",
    )])
    .await;
    let (store, _, _) = new_store();
    let server = store.add_server("A", &fake.url(), Some("t")).await.unwrap();
    wait_until("list", || !store.server_sessions(server).is_empty()).await;
    let key = SessionKey::new(server, sid(10));
    let mut changes = store.subscribe();

    store.abort_session(key).await.unwrap();
    assert_eq!(fake.aborts(), vec![id(10)]);

    let s = store
        .set_model(key, "anthropic", "opus", Some("high".into()))
        .await
        .unwrap();
    assert_eq!(s.model.as_deref(), Some("opus"));
    assert_eq!(fake.models()[0].1.thinking.as_deref(), Some("high"));
    assert_eq!(
        store.server_sessions(server)[0].model.as_deref(),
        Some("opus")
    );

    store.rename_session(key, "new title").await.unwrap();
    assert_eq!(fake.updates()[0].1.title.as_deref(), Some("new title"));
    assert_eq!(fake.updates()[0].1.archived, None);
    assert_eq!(
        store.server_sessions(server)[0].title.as_deref(),
        Some("new title")
    );

    store.archive_session(key, true).await.unwrap();
    assert_eq!(fake.updates()[1].1.archived, Some(true));
    assert!(store.server_sessions(server)[0].archived_at.is_some());
    store.archive_session(key, false).await.unwrap();
    assert!(store.server_sessions(server)[0].archived_at.is_none());

    // The list changed, so subscribers heard about it.
    let mut got = false;
    while let Ok(c) = changes.try_recv() {
        got |= c == Change::Sessions(server);
    }
    assert!(got);

    // A missing session is an error and changes nothing.
    let missing = SessionKey::new(server, sid(99));
    assert!(store.rename_session(missing, "x").await.is_err());
    store.shutdown();
}

#[tokio::test]
async fn rename_server_updates_the_store_and_the_cache() {
    let a = fake_with_sessions(vec![]).await;
    let (store, cache, _) = new_store();
    let id = store.add_server("A", &a.url(), Some("ta")).await.unwrap();
    store.rename_server(id, "Home").await.unwrap();
    assert_eq!(store.servers()[0].config.name, "Home");
    assert_eq!(cache.list_servers().unwrap()[0].name, "Home");
    assert!(
        store
            .rename_server(perry_client_core::ServerId(99), "x")
            .await
            .is_err()
    );
    store.shutdown();
}

#[tokio::test]
async fn delegates_stay_out_of_the_top_level_lists() {
    let mut child = session_json(11, 1, 2, "running", "2026-03-02T00:00:00Z");
    child["trigger"] = json!("delegate");
    child["parent_session_id"] = json!(common::id(10));
    let fake = fake_with_sessions(vec![
        session_json(10, 1, 2, "idle", "2026-03-01T00:00:00Z"),
        child,
    ])
    .await;
    let (store, _, _) = new_store();
    let server = store.add_server("A", &fake.url(), Some("t")).await.unwrap();
    wait_until("list", || !store.server_sessions(server).is_empty()).await;
    let parent = SessionKey::new(server, sid(10));

    // The list of the workspace has no delegates, and the store knows none yet.
    assert_eq!(store.sessions(SessionFilter::default()).len(), 1);
    assert!(store.delegates(parent).is_empty());

    // The delegates call fills the store. The top-level lists stay the same.
    let loaded = store.load_delegates(parent).await.unwrap();
    assert_eq!(loaded.len(), 1);
    let delegates = store.delegates(parent);
    assert_eq!(delegates.len(), 1);
    assert_eq!(delegates[0].id, sid(11));
    assert_eq!(delegates[0].parent_session_id, Some(sid(10)));
    assert_eq!(store.sessions(SessionFilter::default()).len(), 1);
    assert_eq!(store.server_sessions(server).len(), 1);

    store.shutdown();
}

fn child_json(
    n: u64,
    parent: u64,
    trigger: &str,
    created: &str,
    archived: bool,
) -> serde_json::Value {
    let mut v = session_json(n, 1, 2, "idle", created);
    v["trigger"] = json!(trigger);
    v["parent_session_id"] = json!(common::id(parent));
    v["created_at"] = json!(created);
    if archived {
        v["archived_at"] = json!("2026-07-01T00:00:00Z");
    }
    v
}

#[tokio::test]
async fn children_of_both_kinds_stay_out_of_the_lists_and_load_by_kind() {
    let fake = fake_with_sessions(vec![
        session_json(10, 1, 2, "idle", "2026-03-01T00:00:00Z"),
        child_json(11, 10, "delegate", "2026-03-02T00:00:00Z", false),
        child_json(12, 10, "side_chat", "2026-03-03T00:00:00Z", false),
        child_json(13, 10, "side_chat", "2026-03-04T00:00:00Z", true),
    ])
    .await;
    let (store, _, _) = new_store();
    let server = store.add_server("A", &fake.url(), Some("t")).await.unwrap();
    wait_until("list", || !store.server_sessions(server).is_empty()).await;
    let parent = SessionKey::new(server, sid(10));
    assert!(store.children(parent).is_empty());

    // The open children: newest first. The archived one is not in the answer.
    let open = store.load_children(parent, false).await.unwrap();
    assert_eq!(
        open.iter().map(|s| s.id).collect::<Vec<_>>(),
        vec![sid(12), sid(11)]
    );
    assert_eq!(
        store
            .delegates(parent)
            .iter()
            .map(|s| s.id)
            .collect::<Vec<_>>(),
        vec![sid(11)]
    );
    assert_eq!(
        store
            .side_chats(parent)
            .iter()
            .map(|s| s.id)
            .collect::<Vec<_>>(),
        vec![sid(12)]
    );
    // The archived list adds to the store and does not remove the open children.
    let archived = store.load_children(parent, true).await.unwrap();
    assert_eq!(
        archived.iter().map(|s| s.id).collect::<Vec<_>>(),
        vec![sid(13)]
    );
    assert_eq!(
        store
            .children(parent)
            .iter()
            .map(|s| s.id)
            .collect::<Vec<_>>(),
        vec![sid(13), sid(12), sid(11)]
    );
    // The delegates call does not remove the side chats.
    store.load_delegates(parent).await.unwrap();
    assert_eq!(store.children(parent).len(), 3);
    // The top-level lists have the parent only.
    assert_eq!(
        store
            .sessions(SessionFilter {
                include_archived: true,
                ..Default::default()
            })
            .len(),
        1
    );
    assert_eq!(store.server_sessions(server).len(), 1);

    // A child that the server dropped (deleted) goes out of the store with the next load.
    fake.remove_session(&common::id(12));
    store.load_children(parent, false).await.unwrap();
    assert_eq!(
        store
            .children(parent)
            .iter()
            .map(|s| s.id)
            .collect::<Vec<_>>(),
        vec![sid(13), sid(11)]
    );
    store.shutdown();
}

#[tokio::test]
async fn pending_links_are_client_state_and_go_with_the_next_normal_prompt() {
    let fake = fake_with_sessions(vec![
        session_json(10, 1, 2, "idle", "2026-03-01T00:00:00Z"),
        session_json(11, 1, 2, "idle", "2026-03-01T00:00:00Z"),
    ])
    .await;
    let (store, _, _) = new_store();
    let server = store.add_server("A", &fake.url(), Some("t")).await.unwrap();
    wait_until("list", || store.server_sessions(server).len() == 2).await;
    let parent = SessionKey::new(server, sid(10));
    // The links are client state: adding one sends nothing. No duplicates, no self link.
    assert!(store.add_pending_link(parent, sid(11)));
    assert!(!store.add_pending_link(parent, sid(11)));
    assert!(!store.add_pending_link(parent, sid(10)));
    assert!(store.add_pending_link(parent, sid(12)));
    assert_eq!(store.pending_links(parent), vec![sid(11), sid(12)]);
    assert!(store.remove_pending_link(parent, sid(12)));
    assert!(!store.remove_pending_link(parent, sid(12)));
    assert!(fake.prompts().is_empty());

    // A steer carries no link and keeps the list.
    store
        .send_prompt_with_pending_links(parent, "s", PromptBehavior::Steer, vec![])
        .await
        .unwrap();
    assert!(fake.prompts()[0].1.links.is_empty());
    assert_eq!(store.pending_links(parent), vec![sid(11)]);
    // A normal prompt carries the links and clears them.
    store
        .send_prompt_with_pending_links(parent, "go", PromptBehavior::Prompt, vec![])
        .await
        .unwrap();
    assert_eq!(fake.prompts()[1].1.links, vec![sid(11)]);
    assert!(store.pending_links(parent).is_empty());
    // A link that the user adds while the request runs stays: only the sent ones go.
    store.add_pending_link(parent, sid(11));
    store.add_pending_link(parent, sid(13));
    store.clear_sent_links(parent, &[sid(11)]);
    assert_eq!(store.pending_links(parent), vec![sid(13)]);
    store.shutdown();
}

#[tokio::test]
async fn create_side_chat_adds_the_child_and_the_parent_count_follows_rev() {
    let mut parent_json = session_json(10, 1, 2, "idle", "2026-03-01T00:00:00Z");
    parent_json["rev"] = json!(3);
    let fake = fake_with_sessions(vec![parent_json.clone()]).await;
    let (store, _, _) = new_store();
    let server = store.add_server("A", &fake.url(), Some("t")).await.unwrap();
    wait_until("list", || !store.server_sessions(server).is_empty()).await;
    wait_connected(&store, server).await;
    let parent = SessionKey::new(server, sid(10));

    let response = store
        .create_side_chat(
            parent,
            perry_protocol::rest::CreateSideChatRequest {
                prompt: Some("why?".into()),
                client_request_id: Some("r1".into()),
            },
        )
        .await
        .unwrap();
    assert!(response.prompt_error.is_none());
    assert_eq!(response.session.parent_session_id, Some(sid(10)));
    assert_eq!(fake.side_chats().len(), 1);
    assert_eq!(fake.side_chats()[0].0, common::id(10));
    assert_eq!(fake.side_chats()[0].1.prompt.as_deref(), Some("why?"));
    assert_eq!(store.side_chats(parent).len(), 1);
    assert_eq!(
        store.server_sessions(server).len(),
        1,
        "a side chat is not top-level"
    );

    // The server sends the parent with `child_count` 1 and a higher rev. A late older event
    // (rev 2, count 0) does not undo it.
    let mut newer = parent_json.clone();
    newer["rev"] = json!(4);
    newer["child_count"] = json!(1);
    fake.send(ServerMsg::SessionUpdated {
        session: session_of(&newer),
    });
    wait_until("count", || {
        store.server_sessions(server)[0].child_count == 1
    })
    .await;
    let mut older = parent_json;
    older["rev"] = json!(2);
    older["child_count"] = json!(0);
    fake.send(ServerMsg::SessionUpdated {
        session: session_of(&older),
    });
    tokio::time::sleep(std::time::Duration::from_millis(200)).await;
    let now = &store.server_sessions(server)[0];
    assert_eq!((now.child_count, now.rev), (1, 4));
    store.shutdown();
}

#[tokio::test]
async fn a_child_that_an_event_added_during_a_children_load_stays() {
    let fake = fake_with_sessions(vec![
        session_json(10, 1, 2, "idle", "2026-03-01T00:00:00Z"),
        child_json(11, 10, "delegate", "2026-03-02T00:00:00Z", false),
    ])
    .await;
    let (store, _, _) = new_store();
    let server = store.add_server("A", &fake.url(), Some("t")).await.unwrap();
    wait_until("list", || !store.server_sessions(server).is_empty()).await;
    wait_connected(&store, server).await;
    let parent = SessionKey::new(server, sid(10));

    // The server read the list (one child) and the answer waits. A side chat is made now and
    // its event arrives first.
    let gate = fake.gate_next_children();
    let store2 = store.clone();
    let load = tokio::spawn(async move { store2.load_children(parent, false).await.unwrap() });
    tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    let late = session_of(&child_json(
        12,
        10,
        "side_chat",
        "2026-03-03T00:00:00Z",
        false,
    ));
    fake.send(ServerMsg::SessionUpdated { session: late });
    wait_until("event", || store.side_chats(parent).len() == 1).await;
    gate.notify_one();
    let loaded = load.await.unwrap();
    assert_eq!(loaded.len(), 1, "the old answer has one child");
    // The older answer does not remove the newer child.
    assert_eq!(store.side_chats(parent).len(), 1);
    assert_eq!(store.children(parent).len(), 2);
    store.shutdown();
}

#[tokio::test]
async fn fork_session_adds_a_top_level_session_and_returns_the_text() {
    let fake =
        fake_with_sessions(vec![session_json(10, 1, 2, "idle", "2026-03-01T00:00:00Z")]).await;
    let (store, _, _) = new_store();
    let server = store.add_server("A", &fake.url(), Some("t")).await.unwrap();
    wait_until("list", || !store.server_sessions(server).is_empty()).await;
    wait_connected(&store, server).await;
    let source = SessionKey::new(server, sid(10));
    let response = store.fork_session(source, "e7").await.unwrap();
    assert_eq!(response.text, "text of e7");
    assert_eq!(response.session.forked_from, Some(sid(10)));
    assert_eq!(fake.forks(), vec![(common::id(10), "e7".to_owned())]);
    // The new session is in the store, and it is top-level.
    assert_eq!(store.server_sessions(server).len(), 2);
    // A refusal of the server (a cancel by an extension) is an error and adds nothing.
    let err = store.fork_session(source, "bad").await.unwrap_err();
    assert!(err.to_string().contains("cancelled"), "{err}");
    assert_eq!(store.server_sessions(server).len(), 2);
    store.shutdown();
}

/// A recreate (WI-119): the old runner sends the stop, no `gap` comes, and the new runner
/// starts the continue turn at once. The first event of the new epoch makes the client load
/// the entries. At that time the new turn has already sent `agent_start` and a tool call, and
/// the entries (the pi file) do not hold a running tool call. The open page must still show
/// "Working" and the running tool.
#[tokio::test]
async fn an_open_session_shows_the_running_turn_after_a_recreate() {
    let fake = fake_with_sessions(vec![session_json(
        10,
        1,
        2,
        "running",
        "2026-03-01T00:00:00Z",
    )])
    .await;
    fake.set_epoch(sid(10), "a");
    let (store, _, _) = new_store();
    let (_server, key) = open_live(&fake, &store).await;
    for seq in 1..=3 {
        fake.publish(sid(10), seq, message_end(seq as f64, "x"));
    }
    wait_until("3", || {
        store.session_view(key).is_some_and(|v| v.last_seq == 3)
    })
    .await;
    // The new runner process has a new epoch. Its first events are already in its buffer.
    fake.clear_events(sid(10));
    fake.set_epoch(sid(10), "b");
    fake.set_entries(
        sid(10),
        vec![
            user_message(100.0, "before the stop"),
            user_message(101.0, "continue"),
        ],
    );
    let tool = json!({"type": "tool_execution_start", "toolCallId": "t1",
        "toolName": "bash", "args": {"command": "sleep 300"}});
    fake.log_event(sid(10), 1, json!({"type": "agent_start"}));
    fake.log_event(sid(10), 2, tool.clone());
    fake.send_event(sid(10), 1, json!({"type": "agent_start"}));
    wait_until("the new turn shows", || {
        store
            .session_view(key)
            .is_some_and(|v| v.running && v.sync == SyncStatus::Live && v.last_seq == 2)
    })
    .await;
    let view = store.session_view(key).unwrap();
    assert!(!view.tools.is_empty(), "{view:?}");
    store.shutdown();
}

fn texts_of(view: &perry_client_core::SessionView) -> Vec<String> {
    view.messages
        .iter()
        .map(|m| format!("{m:?}"))
        .map(|t| {
            let at = t.find('m').unwrap_or(0);
            t[at..]
                .chars()
                .take_while(|c| c.is_alphanumeric())
                .collect()
        })
        .collect()
}

/// A paged history (WI-137): the session opens with the newest page only. Older pages load on
/// request, in order, until the first entry.
#[tokio::test]
async fn only_the_newest_page_loads_and_older_pages_load_on_request() {
    let fake =
        fake_with_sessions(vec![session_json(10, 1, 2, "idle", "2026-03-01T00:00:00Z")]).await;
    let entries: Vec<_> = (0..25)
        .map(|i| user_message(f64::from(i), &format!("m{i}")))
        .collect();
    fake.set_entries(sid(10), entries);
    fake.set_entries_page_size(Some(10));
    let (store, _, _) = new_store();
    let (_, key) = open_live(&fake, &store).await;
    let view = store.session_view(key).unwrap();
    assert_eq!(view.messages.len(), 10);
    assert_eq!(fake.entries_requests(), 1, "only the newest page");
    assert!(view.older_before.is_some());
    store.load_older_entries(key).await.unwrap();
    let view = store.session_view(key).unwrap();
    assert_eq!(view.messages.len(), 20);
    assert!(view.older_before.is_some() && !view.older_loading);
    store.load_older_entries(key).await.unwrap();
    let view = store.session_view(key).unwrap();
    assert_eq!(view.messages.len(), 25);
    assert_eq!(view.older_before, None);
    let expected: Vec<String> = (0..25).map(|i| format!("m{i}")).collect();
    assert_eq!(texts_of(&view), expected);
    // The history is complete: a call does nothing.
    store.load_older_entries(key).await.unwrap();
    assert_eq!(fake.entries_requests(), 3);
    store.shutdown();
}

/// An older page that arrives during live events keeps them, and a replayed event does not
/// make a duplicate (design section 9.2: replay by message identity).
#[tokio::test]
async fn an_older_page_keeps_the_live_events_and_the_identity_of_messages() {
    let fake =
        fake_with_sessions(vec![session_json(10, 1, 2, "idle", "2026-03-01T00:00:00Z")]).await;
    fake.set_epoch(sid(10), "a");
    let entries: Vec<_> = (0..25)
        .map(|i| user_message(f64::from(i), &format!("m{i}")))
        .collect();
    fake.set_entries(sid(10), entries);
    fake.set_entries_page_size(Some(10));
    let (store, _, _) = new_store();
    let (_, key) = open_live(&fake, &store).await;
    fake.publish(sid(10), 1, message_end(500.0, "live1"));
    wait_until("1", || {
        store.session_view(key).is_some_and(|v| v.last_seq == 1)
    })
    .await;
    store.load_older_entries(key).await.unwrap();
    fake.publish(sid(10), 2, message_end(501.0, "live2"));
    // The same message again with a new `seq`: a replay of an event that the view has.
    fake.publish(sid(10), 3, message_end(500.0, "live1"));
    wait_until("3", || {
        store.session_view(key).is_some_and(|v| v.last_seq == 3)
    })
    .await;
    let view = store.session_view(key).unwrap();
    assert_eq!(view.messages.len(), 22, "20 entries and 2 live messages");
    assert_eq!(view.sync, SyncStatus::Live);
    let texts = texts_of(&view);
    assert_eq!(&texts[..3], ["m5", "m6", "m7"]);
    assert!(
        view.messages[20..]
            .iter()
            .all(|m| matches!(m, perry_client_core::session::Message::Assistant { .. })),
        "{:?}",
        &view.messages[20..]
    );
    store.shutdown();
}

/// A reload after a gap loads the newest page again, not all pages, and a request for an older
/// page that started before the reload does not change the new view.
#[tokio::test]
async fn a_reload_after_a_gap_loads_the_newest_page_only() {
    let fake =
        fake_with_sessions(vec![session_json(10, 1, 2, "idle", "2026-03-01T00:00:00Z")]).await;
    fake.set_epoch(sid(10), "a");
    let entries: Vec<_> = (0..25)
        .map(|i| user_message(f64::from(i), &format!("m{i}")))
        .collect();
    fake.set_entries(sid(10), entries);
    fake.set_entries_page_size(Some(10));
    let (store, _, _) = new_store();
    let (_, key) = open_live(&fake, &store).await;
    store.load_older_entries(key).await.unwrap();
    assert_eq!(store.session_view(key).unwrap().messages.len(), 20);
    let before = store.session_view(key).unwrap().history_gen;
    let requests = fake.entries_requests();
    fake.clear_events(sid(10));
    fake.set_resync_unknown(true);
    fake.send(ServerMsg::Gap {
        session_id: sid(10),
    });
    wait_until("reloaded", || {
        store
            .session_view(key)
            .is_some_and(|v| v.history_gen > before && v.sync == SyncStatus::Live)
    })
    .await;
    let view = store.session_view(key).unwrap();
    assert_eq!(view.messages.len(), 10, "the newest page only");
    assert!(view.older_before.is_some());
    assert_eq!(fake.entries_requests(), requests + 1, "one request");
    // The older pages load again from the new cursor.
    store.load_older_entries(key).await.unwrap();
    assert_eq!(store.session_view(key).unwrap().messages.len(), 20);
    store.shutdown();
}

/// A failed request for an older page shows in the view, changes nothing else, and the next
/// call is a new try.
#[tokio::test]
async fn a_failed_older_page_can_be_tried_again() {
    let fake =
        fake_with_sessions(vec![session_json(10, 1, 2, "idle", "2026-03-01T00:00:00Z")]).await;
    let entries: Vec<_> = (0..25)
        .map(|i| user_message(f64::from(i), &format!("m{i}")))
        .collect();
    fake.set_entries(sid(10), entries);
    fake.set_entries_page_size(Some(10));
    let (store, _, _) = new_store();
    let (_, key) = open_live(&fake, &store).await;
    fake.fail_entries(true);
    assert!(store.load_older_entries(key).await.is_err());
    let view = store.session_view(key).unwrap();
    assert!(view.older_failed && !view.older_loading);
    assert_eq!(view.messages.len(), 10);
    assert!(view.older_before.is_some());
    fake.fail_entries(false);
    store.load_older_entries(key).await.unwrap();
    let view = store.session_view(key).unwrap();
    assert!(!view.older_failed);
    assert_eq!(view.messages.len(), 20);
    store.shutdown();
}

/// The runner replaced an event that was too large. The client reloads the entries one time.
/// Later events and a later replaced event are separate.
#[tokio::test]
async fn an_event_that_was_too_large_makes_one_reload() {
    let fake =
        fake_with_sessions(vec![session_json(10, 1, 2, "idle", "2026-03-01T00:00:00Z")]).await;
    fake.set_epoch(sid(10), "a");
    fake.set_entries(sid(10), vec![user_message(1.0, "m1")]);
    let (store, _, _) = new_store();
    let (_, key) = open_live(&fake, &store).await;
    let too_large =
        json!({"type": "perry_event_too_large", "original_type": "message_end", "bytes": 99});
    let requests = fake.entries_requests();
    fake.publish(sid(10), 1, too_large.clone());
    wait_until("reload", || fake.entries_requests() == requests + 1).await;
    wait_until("live", || {
        store
            .session_view(key)
            .is_some_and(|v| v.sync == SyncStatus::Live)
    })
    .await;
    // The same event again (a replay) and a normal event: no reload.
    fake.send_event(sid(10), 1, too_large.clone());
    fake.publish(sid(10), 2, message_end(2.0, "x"));
    wait_until("2", || {
        store.session_view(key).is_some_and(|v| v.last_seq == 2)
    })
    .await;
    assert_eq!(fake.entries_requests(), requests + 1);
    // A new replaced event is a new reload.
    fake.publish(sid(10), 3, too_large);
    wait_until("second reload", || fake.entries_requests() == requests + 2).await;
    store.shutdown();
}

/// The user sees the newest page at once (WI-137): the session is live with the newest messages
/// while no older page is available, and the actor asks for no older page by itself.
#[tokio::test]
async fn the_newest_page_shows_without_waiting_for_older_pages() {
    let fake =
        fake_with_sessions(vec![session_json(10, 1, 2, "idle", "2026-03-01T00:00:00Z")]).await;
    let entries: Vec<_> = (0..25)
        .map(|i| user_message(f64::from(i), &format!("m{i}")))
        .collect();
    fake.set_entries(sid(10), entries);
    fake.set_entries_page_size(Some(10));
    // Any request for an older page would hang. The view must not need one.
    fake.hang_older_entries(true);
    let (store, _, _) = new_store();
    let (_, key) = open_live(&fake, &store).await;
    let view = store.session_view(key).unwrap();
    assert_eq!(view.sync, SyncStatus::Live);
    let expected: Vec<String> = (15..25).map(|i| format!("m{i}")).collect();
    assert_eq!(texts_of(&view), expected, "the newest page, newest last");
    assert_eq!(fake.entries_requests(), 1);
    // The view stays as it is while an older page is pending.
    let pending = {
        let store = store.clone();
        tokio::spawn(async move { store.load_older_entries(key).await })
    };
    wait_until("loading", || {
        store.session_view(key).is_some_and(|v| v.older_loading)
    })
    .await;
    // The live view does not change while the older page is pending.
    assert_eq!(texts_of(&store.session_view(key).unwrap()), expected);
    pending.abort();
    store.shutdown();
}

// ---- thread links across workspaces (WI-148, design v9 section 10.4) ----

fn link_item(n: u64, other: u64, name: &str) -> serde_json::Value {
    json!({"id": format!("link-{n}"),
           "workspace": {"id": id(other), "name": name, "slug": name.to_lowercase()},
           "created_by": id(900), "created_at": "2026-12-04T10:00:00Z"})
}

fn ws_id(n: u64) -> perry_protocol::WorkspaceId {
    id(n).parse().unwrap()
}

#[tokio::test]
async fn the_groups_of_the_linked_workspaces_load_when_asked_and_sort_by_name() {
    let fake = fake_with_sessions(vec![
        session_json(10, 1, 2, "idle", "2026-03-01T00:00:00Z"),
        session_json(40, 2, 2, "idle", "2026-03-02T00:00:00Z"),
        session_json(50, 3, 2, "idle", "2026-03-03T00:00:00Z"),
    ])
    .await;
    fake.set_links(Some(vec![
        link_item(2, 3, "Zeta"),
        link_item(1, 2, "alpha"),
    ]));
    let (store, _, _) = new_store();
    let server = store.add_server("A", &fake.url(), Some("t")).await.unwrap();
    wait_until("list", || !store.server_sessions(server).is_empty()).await;
    // Nothing loads until the UI asks (the picker opens): an old server gets no request.
    assert!(store.linked_groups(server, ws_id(1)).is_empty());
    assert_eq!(fake.links_requests(), 0);
    store
        .refresh_linked_workspaces(server, ws_id(1))
        .await
        .unwrap();
    let groups = store.linked_groups(server, ws_id(1));
    let names: Vec<_> = groups.iter().map(|g| g.workspace.name.as_str()).collect();
    assert_eq!(names, vec!["alpha", "Zeta"]);
    assert_eq!(groups[0].sessions[0].id, sid(40));
    assert_eq!(groups[1].sessions[0].id, sid(50));
    store.shutdown();
}

#[tokio::test]
async fn an_old_server_gives_no_groups_and_a_forbidden_workspace_gives_no_group() {
    let fake = fake_with_sessions(vec![
        session_json(40, 2, 2, "idle", "2026-03-02T00:00:00Z"),
        session_json(50, 3, 2, "idle", "2026-03-03T00:00:00Z"),
    ])
    .await;
    // No links route: 404 is not an error.
    fake.set_links(None);
    let (store, _, _) = new_store();
    let server = store.add_server("A", &fake.url(), Some("t")).await.unwrap();
    wait_until("ws", || store.workspaces(server).len() == 1).await;
    store
        .refresh_linked_workspaces(server, ws_id(1))
        .await
        .unwrap();
    assert!(store.linked_groups(server, ws_id(1)).is_empty());
    // A workspace that the user cannot view has no group. The other group stays.
    fake.set_links(Some(vec![
        link_item(1, 2, "Fabrum"),
        link_item(2, 3, "Secret"),
    ]));
    fake.set_list_forbidden(&id(3), true);
    store
        .refresh_linked_workspaces(server, ws_id(1))
        .await
        .unwrap();
    let groups = store.linked_groups(server, ws_id(1));
    assert_eq!(groups.len(), 1);
    assert_eq!(groups[0].workspace.name, "Fabrum");
    store.shutdown();
}

#[tokio::test]
async fn a_link_change_event_loads_the_groups_again_after_the_first_load() {
    let fake =
        fake_with_sessions(vec![session_json(40, 2, 2, "idle", "2026-03-02T00:00:00Z")]).await;
    fake.set_links(Some(vec![]));
    let (store, _, _) = new_store();
    let server = store.add_server("A", &fake.url(), Some("t")).await.unwrap();
    wait_until("ws", || store.workspaces(server).len() == 1).await;
    // An event before the first load starts no request.
    fake.send(ServerMsg::WorkspaceLinksChanged {
        workspace_id: ws_id(1),
    });
    tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    assert_eq!(fake.links_requests(), 0);
    store
        .refresh_linked_workspaces(server, ws_id(1))
        .await
        .unwrap();
    assert!(store.linked_groups(server, ws_id(1)).is_empty());
    // A person links a workspace. The event gives the group without a call of the UI.
    fake.set_links(Some(vec![link_item(1, 2, "Fabrum")]));
    fake.send(ServerMsg::WorkspaceLinksChanged {
        workspace_id: ws_id(1),
    });
    wait_until("the group", || {
        store.linked_groups(server, ws_id(1)).len() == 1
    })
    .await;
    // The link goes: the group goes.
    fake.set_links(Some(vec![]));
    fake.send(ServerMsg::WorkspaceLinksChanged {
        workspace_id: ws_id(1),
    });
    wait_until("no group", || {
        store.linked_groups(server, ws_id(1)).is_empty()
    })
    .await;
    store.shutdown();
}

#[tokio::test]
async fn a_pending_link_in_another_workspace_keeps_the_workspace_and_sends_only_the_id() {
    let fake = fake_with_sessions(vec![
        session_json(10, 1, 2, "idle", "2026-03-01T00:00:00Z"),
        session_json(40, 2, 2, "idle", "2026-03-02T00:00:00Z"),
    ])
    .await;
    let (store, _, _) = new_store();
    let server = store.add_server("A", &fake.url(), Some("t")).await.unwrap();
    wait_until("list", || !store.server_sessions(server).is_empty()).await;
    let parent = SessionKey::new(server, sid(10));
    let fabrum = perry_protocol::workspace_links::LinkedWorkspace {
        id: ws_id(2),
        name: "Fabrum".to_owned(),
        slug: "fabrum".to_owned(),
    };
    assert!(store.add_pending_link_in(parent, sid(40), Some(fabrum.clone())));
    // A second add (with or without a workspace) is a duplicate.
    assert!(!store.add_pending_link(parent, sid(40)));
    let entries = store.pending_link_entries(parent);
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].workspace.as_ref(), Some(&fabrum));
    assert_eq!(store.pending_links(parent), vec![sid(40)]);
    store
        .send_prompt_with_pending_links(parent, "go", PromptBehavior::Prompt, vec![])
        .await
        .unwrap();
    // The request has the id only (the contract is `links: [session_id]`).
    assert_eq!(fake.prompts()[0].1.links, vec![sid(40)]);
    assert!(store.pending_link_entries(parent).is_empty());
    store.shutdown();
}
