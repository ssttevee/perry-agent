//! Tests of the session `rev` ordering rule (WI-044, bug 7).

mod common;

use common::*;
use perry_client_core::{Cache, ClientStore, ServerId};
use perry_protocol::SessionMode;
use perry_protocol::client_ws::ServerMsg;
use perry_protocol::rest::CreateSessionRequest;
use perry_protocol::{ProjectId, Session};
use serde_json::{Value, json};

/// The session that the fake creates first (number 5000), with a `rev` and a status.
fn created(rev: u64, status: &str) -> Session {
    let mut v = session_json(5000, 1, 2, status, "2026-06-01T00:00:00Z");
    v["project_id"] = json!(id(2));
    v["rev"] = json!(rev);
    session_of(&v)
}

fn request() -> CreateSessionRequest {
    CreateSessionRequest {
        mode: SessionMode::Checkout,
        base_branch: None,
        title: None,
        model: None,
        prompt: Some("go".into()),
        links: vec![],
        thinking: None,
        client_request_id: None,
        attachments: vec![],
        private: false,
    }
}

fn status_of(store: &ClientStore, server: ServerId, n: u64) -> Option<(String, u64)> {
    store
        .server_sessions(server)
        .into_iter()
        .find(|s| s.id == sid(n))
        .map(|s| (serde_json::to_value(s.status).unwrap().to_string(), s.rev))
}

fn running() -> String {
    "\"running\"".into()
}

fn idle() -> String {
    "\"idle\"".into()
}

/// Start a create that waits at the server, and return the task and the gate.
async fn start_create(
    store: &ClientStore,
    server: ServerId,
    fake: &Fake,
) -> (
    tokio::task::JoinHandle<()>,
    std::sync::Arc<tokio::sync::Notify>,
) {
    let gate = fake.gate_create();
    let store2 = store.clone();
    let task = tokio::spawn(async move {
        store2
            .create_session(server, id(2).parse::<ProjectId>().unwrap(), request())
            .await
            .unwrap();
    });
    wait_until("create reached the server", || fake.created().len() == 1).await;
    (task, gate)
}

#[tokio::test]
async fn a_create_answer_after_the_running_event_does_not_win() {
    let fake = fake_with_sessions(vec![]).await;
    let (store, _, _) = new_store();
    let server = store.add_server("A", &fake.url(), Some("t")).await.unwrap();
    wait_connected(&store, server).await;
    let (task, gate) = start_create(&store, server, &fake).await;

    // The server sent the first prompt and published `running` (rev 2) before it answers.
    fake.send(ServerMsg::SessionUpdated {
        session: created(2, "running"),
    });
    wait_until("running event", || {
        status_of(&store, server, 5000) == Some((running(), 2))
    })
    .await;

    // The answer is the older row (rev 1, idle). It must not replace the newer one.
    gate.notify_one();
    task.await.unwrap();
    assert_eq!(status_of(&store, server, 5000), Some((running(), 2)));
}

#[tokio::test]
async fn a_run_that_ends_before_the_answer_stays_ended() {
    let fake = fake_with_sessions(vec![]).await;
    let (store, _, _) = new_store();
    let server = store.add_server("A", &fake.url(), Some("t")).await.unwrap();
    wait_connected(&store, server).await;
    let (task, gate) = start_create(&store, server, &fake).await;

    fake.send(ServerMsg::SessionUpdated {
        session: created(2, "running"),
    });
    fake.send(ServerMsg::SessionUpdated {
        session: created(3, "idle"),
    });
    wait_until("idle event", || {
        status_of(&store, server, 5000) == Some((idle(), 3))
    })
    .await;
    gate.notify_one();
    task.await.unwrap();
    assert_eq!(status_of(&store, server, 5000), Some((idle(), 3)));
}

#[tokio::test]
async fn events_apply_by_rev_and_not_by_arrival() {
    let fake = fake_with_sessions(vec![]).await;
    let (store, _, _) = new_store();
    let server = store.add_server("A", &fake.url(), Some("t")).await.unwrap();
    wait_connected(&store, server).await;
    for (rev, status) in [(1, "idle"), (4, "running"), (2, "idle")] {
        fake.send(ServerMsg::SessionUpdated {
            session: created(rev, status),
        });
    }
    // An equal rev is the same state (or a server without rev): the last one wins.
    wait_until("rev 4", || {
        status_of(&store, server, 5000) == Some((running(), 4))
    })
    .await;
    tokio::time::sleep(std::time::Duration::from_millis(100)).await;
    assert_eq!(status_of(&store, server, 5000), Some((running(), 4)));
    fake.send(ServerMsg::SessionUpdated {
        session: created(4, "idle"),
    });
    wait_until("equal rev", || {
        status_of(&store, server, 5000) == Some((idle(), 4))
    })
    .await;
}

#[tokio::test]
async fn a_stale_list_and_a_reconnect_keep_the_newer_row() {
    let mut row = session_json(5000, 1, 2, "idle", "2026-06-01T00:00:00Z");
    row["rev"] = json!(1);
    let fake = fake_with_sessions(vec![row.clone()]).await;
    let (store, cache, _) = new_store();
    let server = store.add_server("A", &fake.url(), Some("t")).await.unwrap();
    wait_until("loaded", || status_of(&store, server, 5000).is_some()).await;

    fake.send(ServerMsg::SessionUpdated {
        session: created(3, "running"),
    });
    wait_until("running event", || {
        status_of(&store, server, 5000) == Some((running(), 3))
    })
    .await;

    // A reconnect loads the list again. The list is older (rev 1): the row stays.
    let connections = fake.total_connections();
    fake.kick();
    wait_until("reconnect", || fake.total_connections() > connections).await;
    wait_connected(&store, server).await;
    tokio::time::sleep(std::time::Duration::from_millis(150)).await;
    assert_eq!(status_of(&store, server, 5000), Some((running(), 3)));
    let cached: Vec<Session> = cache.load(server).unwrap().sessions;
    assert_eq!(cached.iter().find(|s| s.id == sid(5000)).unwrap().rev, 3);

    // A list that is newer replaces the row.
    let mut newer: Value = row;
    newer["rev"] = json!(7);
    newer["status"] = json!("idle");
    fake.replace_session(newer);
    let connections = fake.total_connections();
    fake.kick();
    wait_until("reconnect 2", || fake.total_connections() > connections).await;
    wait_until("newer list", || {
        status_of(&store, server, 5000) == Some((idle(), 7))
    })
    .await;
}

#[tokio::test]
async fn a_list_that_was_made_before_an_event_does_not_remove_the_new_session() {
    let fake = fake_with_sessions(vec![]).await;
    let (store, _, _) = new_store();
    let server = store.add_server("A", &fake.url(), Some("t")).await.unwrap();
    wait_connected(&store, server).await;
    // The next list (after a reconnect) takes its snapshot, which has no session, and waits.
    let gate = fake.gate_next_list();
    let connections = fake.total_connections();
    fake.kick();
    wait_until("reconnect", || fake.total_connections() > connections).await;
    // A session is made now (the actor waits for the list, so the answer of the create call is
    // the first thing that the store sees of it).
    store
        .create_session(server, id(2).parse::<ProjectId>().unwrap(), request())
        .await
        .unwrap();
    assert!(status_of(&store, server, 5000).is_some());
    gate.notify_one();
    tokio::time::sleep(std::time::Duration::from_millis(300)).await;
    assert!(status_of(&store, server, 5000).is_some());
}
