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

#[tokio::test]
async fn a_restarted_runner_resets_the_sequence() {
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
    // The runner restarted. Sequence numbers start again at 1.
    fake.clear_events(sid(10));
    fake.log_event(sid(10), 1, message_end(101.0, "y"));
    fake.log_event(sid(10), 2, message_end(102.0, "y"));
    fake.set_entries(sid(10), vec![user_message(100.0, "after restart")]);
    fake.block_ws(false);
    wait_until("reset", || {
        store
            .session_view(key)
            .is_some_and(|v| v.last_seq == 2 && v.sync == SyncStatus::Live)
    })
    .await;
    assert_eq!(store.session_view(key).unwrap().messages.len(), 1);
    fake.publish(sid(10), 3, message_end(103.0, "y"));
    wait_until("3", || {
        store.session_view(key).is_some_and(|v| v.last_seq == 3)
    })
    .await;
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
            },
        )
        .await
        .unwrap();
    assert_eq!(fake.created().len(), 1);
    assert!(
        store
            .server_sessions(server)
            .iter()
            .any(|s| s.id == session.id)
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
