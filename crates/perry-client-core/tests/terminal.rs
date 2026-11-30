//! The terminal stream of the store against the fake server.

mod common;

use common::*;
use perry_client_core::{Change, TerminalEvent, TerminalKey};
use perry_protocol::client_ws::{ClientMsg, ServerMsg};
use perry_protocol::terminal::encode;
use perry_protocol::{TerminalExitReason, TerminalId, Topic};

fn terminal_id() -> TerminalId {
    "018f6b2e-7c3c-7000-8000-0000000000a1".parse().unwrap()
}

fn replay(seq: u64, data: &[u8]) -> ServerMsg {
    ServerMsg::TerminalReplay {
        terminal_id: terminal_id(),
        seq,
        data: encode(data),
        start_size: None,
        resizes: Vec::new(),
    }
}

fn output(seq: u64, data: &[u8]) -> ServerMsg {
    ServerMsg::TerminalOutput {
        terminal_id: terminal_id(),
        seq,
        data: encode(data),
    }
}

fn topic_msgs(fake: &Fake) -> Vec<&'static str> {
    let want = Topic::Terminal(terminal_id());
    fake.client_msgs()
        .iter()
        .filter_map(|m| match m {
            ClientMsg::Subscribe { topics } if topics.contains(&want) => Some("subscribe"),
            ClientMsg::Unsubscribe { topics } if topics.contains(&want) => Some("unsubscribe"),
            _ => None,
        })
        .collect()
}

async fn events_until(
    store: &perry_client_core::ClientStore,
    key: TerminalKey,
    want: usize,
) -> Vec<TerminalEvent> {
    let mut all = Vec::new();
    for _ in 0..200 {
        all.extend(store.take_terminal_events(key));
        if all.len() >= want {
            return all;
        }
        tokio::time::sleep(std::time::Duration::from_millis(25)).await;
    }
    panic!("not enough terminal events: {all:?}");
}

#[tokio::test]
async fn watch_replay_output_input_resize_and_exit() {
    let fake = fake_with_sessions(vec![]).await;
    let (store, _, _) = new_store();
    let server = store.add_server("A", &fake.url(), Some("t")).await.unwrap();
    wait_connected(&store, server).await;
    let mut changes = store.subscribe();
    let key = TerminalKey::new(server, terminal_id());
    store.watch_terminal(key).unwrap();
    wait_until("subscribe", || topic_msgs(&fake) == ["subscribe"]).await;

    fake.send(replay(0, b"abc"));
    fake.send(output(3, b"def"));
    let events = events_until(&store, key, 2).await;
    assert_eq!(
        events,
        vec![
            TerminalEvent::Replay {
                data: b"abc".to_vec(),
                start_size: None,
                resizes: Vec::new(),
            },
            TerminalEvent::Output {
                data: b"def".to_vec()
            },
        ]
    );
    // The change stream told the UI.
    let mut saw = false;
    while let Ok(change) = changes.try_recv() {
        saw |= change == Change::Terminal(key);
    }
    assert!(saw, "a Change::Terminal came");

    store.terminal_input(key, b"ls\n").unwrap();
    store.terminal_resize(key, 100, 30).unwrap();
    assert!(store.terminal_resize(key, 1, 30).is_err(), "limits");
    wait_until("input and resize", || {
        let msgs = fake.client_msgs();
        msgs.contains(&ClientMsg::TerminalInput {
            terminal_id: terminal_id(),
            data: encode(b"ls\n"),
        }) && msgs.contains(&ClientMsg::TerminalResize {
            terminal_id: terminal_id(),
            cols: 100,
            rows: 30,
        })
    })
    .await;

    fake.send(ServerMsg::TerminalExited {
        terminal_id: terminal_id(),
        code: Some(0),
        reason: TerminalExitReason::Exited,
    });
    let events = events_until(&store, key, 1).await;
    assert_eq!(
        events,
        vec![TerminalEvent::Exited {
            code: Some(0),
            reason: TerminalExitReason::Exited
        }]
    );
    store.unwatch_terminal(key);
    wait_until("unsubscribe", || {
        topic_msgs(&fake).last() == Some(&"unsubscribe")
    })
    .await;
    store.shutdown();
}

#[tokio::test]
async fn a_hole_or_a_gap_subscribes_again_and_the_new_replay_resets_the_view() {
    let fake = fake_with_sessions(vec![]).await;
    let (store, _, _) = new_store();
    let server = store.add_server("A", &fake.url(), Some("t")).await.unwrap();
    wait_connected(&store, server).await;
    let key = TerminalKey::new(server, terminal_id());
    store.watch_terminal(key).unwrap();
    wait_until("subscribe", || topic_msgs(&fake) == ["subscribe"]).await;
    fake.send(replay(0, b"abc"));
    fake.send(output(50, b"far"));
    wait_until("resubscribe after a hole", || {
        topic_msgs(&fake) == ["subscribe", "unsubscribe", "subscribe"]
    })
    .await;
    fake.send(replay(0, b"abcdefgh"));
    fake.send(ServerMsg::TerminalGap {
        terminal_id: terminal_id(),
    });
    wait_until("resubscribe after a gap", || topic_msgs(&fake).len() == 5).await;
    fake.send(replay(0, b"abcdefghij"));
    // The last replay replaces the queue, so the UI sees one event: the new replay.
    let mut last = Vec::new();
    for _ in 0..100 {
        last.extend(store.take_terminal_events(key));
        if last.last()
            == Some(&TerminalEvent::Replay {
                data: b"abcdefghij".to_vec(),
                start_size: None,
                resizes: Vec::new(),
            })
        {
            break;
        }
        tokio::time::sleep(std::time::Duration::from_millis(25)).await;
    }
    assert_eq!(
        last.last(),
        Some(&TerminalEvent::Replay {
            data: b"abcdefghij".to_vec(),
            start_size: None,
            resizes: Vec::new(),
        })
    );
    store.shutdown();
}

#[tokio::test]
async fn a_reconnect_subscribes_again() {
    let fake = fake_with_sessions(vec![]).await;
    let (store, _, _) = new_store();
    let server = store.add_server("A", &fake.url(), Some("t")).await.unwrap();
    wait_connected(&store, server).await;
    let key = TerminalKey::new(server, terminal_id());
    store.watch_terminal(key).unwrap();
    wait_until("subscribe", || topic_msgs(&fake) == ["subscribe"]).await;
    fake.send(replay(0, b"abc"));
    events_until(&store, key, 1).await;
    fake.kick();
    wait_until("a second connection", || fake.total_connections() == 2).await;
    wait_until("subscribed again", || {
        topic_msgs(&fake) == ["subscribe", "subscribe"]
    })
    .await;
    // Output of the new stream is dropped until its replay comes, then it follows.
    fake.send(output(3, b"stale"));
    fake.send(replay(0, b"abcdef"));
    fake.send(output(6, b"g"));
    let events = events_until(&store, key, 2).await;
    assert_eq!(
        events,
        vec![
            TerminalEvent::Replay {
                data: b"abcdef".to_vec(),
                start_size: None,
                resizes: Vec::new(),
            },
            TerminalEvent::Output {
                data: b"g".to_vec()
            },
        ]
    );
    store.shutdown();
}
