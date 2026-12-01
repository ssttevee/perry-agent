//! Tests of `RunnerClient` against a scripted server. No daemon, no pi.
#![cfg(feature = "client")]

use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use perry_protocol::client_ws::ResyncStatus;
use perry_protocol::runner::{RunnerToServer, ServerToRunner};
use perry_protocol::{RUNNER_PROTOCOL_VERSION, RequestId, SessionId};
use perry_runner::client::{ClientConfig, ClientError, ClientEvent, RunnerClient};
use serde_json::json;
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::mpsc::Receiver;
use tokio_tungstenite::WebSocketStream;
use tokio_tungstenite::tungstenite::Message;

struct Server {
    listener: TcpListener,
}

struct Peer {
    ws: WebSocketStream<TcpStream>,
}

impl Server {
    async fn new() -> Self {
        Self {
            listener: TcpListener::bind("127.0.0.1:0").await.unwrap(),
        }
    }

    fn config(&self) -> ClientConfig {
        let mut c = ClientConfig::new(
            format!("ws://{}", self.listener.local_addr().unwrap()),
            "tok",
        );
        c.backoff_min = Duration::from_millis(300);
        c.backoff_max = Duration::from_millis(300);
        c
    }

    /// Accept one connection, check `hello` and answer with `hello_ack`.
    async fn accept(&self) -> Peer {
        let (stream, _) = tokio::time::timeout(Duration::from_secs(10), self.listener.accept())
            .await
            .expect("the client must connect")
            .unwrap();
        let mut peer = Peer {
            ws: tokio_tungstenite::accept_async(stream).await.unwrap(),
        };
        match peer.recv().await {
            ServerToRunner::Hello { token, protocol } => {
                assert_eq!(token, "tok");
                assert_eq!(protocol, RUNNER_PROTOCOL_VERSION);
            }
            other => panic!("expected hello, got {other:?}"),
        }
        peer.send(RunnerToServer::HelloAck {
            runner_version: "test".into(),
            protocol: RUNNER_PROTOCOL_VERSION,
            boot_id: None,
            build: None,
        })
        .await;
        peer
    }
}

impl Peer {
    async fn recv(&mut self) -> ServerToRunner {
        loop {
            let frame = tokio::time::timeout(Duration::from_secs(10), self.ws.next())
                .await
                .expect("timeout")
                .expect("closed")
                .expect("error");
            if let Message::Text(t) = frame {
                return serde_json::from_str(t.as_str()).unwrap();
            }
        }
    }

    async fn send(&mut self, msg: RunnerToServer) {
        self.ws
            .send(Message::text(serde_json::to_string(&msg).unwrap()))
            .await
            .unwrap();
    }

    async fn event(&mut self, sid: SessionId, seq: u64, replay_of: Option<RequestId>) {
        self.send(RunnerToServer::SessionEvent {
            epoch: None,
            session_id: sid,
            seq,
            event: json!({"type": "e", "n": seq}),
            replay_of,
        })
        .await;
    }

    /// Wait for the next request that is not a keepalive `ping`.
    async fn request(&mut self) -> ServerToRunner {
        loop {
            match self.recv().await {
                ServerToRunner::Ping { id } => self.send(RunnerToServer::Pong { id }).await,
                other => return other,
            }
        }
    }
}

async fn next(rx: &mut Receiver<ClientEvent>) -> ClientEvent {
    tokio::time::timeout(Duration::from_secs(10), rx.recv())
        .await
        .expect("timeout while waiting for a client event")
        .expect("event channel closed")
}

/// Wait until the client has connected (it consumed `hello_ack`).
async fn connected(rx: &mut Receiver<ClientEvent>) {
    loop {
        if matches!(next(rx).await, ClientEvent::Connected { .. }) {
            return;
        }
    }
}

/// The next `SessionEvent` (skip other events).
async fn next_seq(rx: &mut Receiver<ClientEvent>) -> (u64, bool) {
    loop {
        if let ClientEvent::SessionEvent { seq, replay, .. } = next(rx).await {
            return (seq, replay);
        }
    }
}

#[tokio::test]
async fn a_request_in_flight_fails_with_disconnected_and_the_client_reconnects() {
    let server = Server::new().await;
    let (client, mut rx) = RunnerClient::spawn(server.config());
    let mut peer = server.accept().await;
    assert!(matches!(next(&mut rx).await, ClientEvent::Connected { .. }));

    let c = client.clone();
    let call = tokio::spawn(async move { c.ping().await });
    // The server reads the request and closes the connection without an answer.
    match peer.recv().await {
        ServerToRunner::Ping { .. } => {}
        other => panic!("unexpected {other:?}"),
    }
    drop(peer);
    assert_eq!(call.await.unwrap(), Err(ClientError::Disconnected));
    assert!(matches!(next(&mut rx).await, ClientEvent::Disconnected));
    // During the backoff, a request fails at once and is not sent.
    assert_eq!(client.ping().await, Err(ClientError::NotConnected));

    // The client connects again. Requests work.
    let mut peer = server.accept().await;
    client.wait_connected(Duration::from_secs(5)).await.unwrap();
    let c = client.clone();
    let call = tokio::spawn(async move { c.ping().await });
    match peer.recv().await {
        ServerToRunner::Ping { id } => peer.send(RunnerToServer::Pong { id }).await,
        other => panic!("unexpected {other:?}"),
    }
    call.await.unwrap().unwrap();
    client.shutdown().await;
}

#[tokio::test]
async fn duplicates_are_dropped_and_a_jump_triggers_a_resync() {
    let server = Server::new().await;
    let (client, mut rx) = RunnerClient::spawn(server.config());
    let mut peer = server.accept().await;
    connected(&mut rx).await;
    let sid = SessionId::new();
    client.track_session(sid, 0);

    peer.event(sid, 1, None).await;
    peer.event(sid, 2, None).await;
    peer.event(sid, 2, None).await; // a duplicate
    peer.event(sid, 4, None).await; // a jump: seq 3 is missing
    assert_eq!(next_seq(&mut rx).await, (1, false));
    assert_eq!(next_seq(&mut rx).await, (2, false));

    // The client asks for the events after seq 2.
    let resync_id = match peer.request().await {
        ServerToRunner::Resync {
            id,
            session_id,
            since_seq,
            ..
        } => {
            assert_eq!((session_id, since_seq), (sid, 2));
            id
        }
        other => panic!("unexpected {other:?}"),
    };
    // A live event during the resync is dropped. The replay covers it.
    peer.event(sid, 5, None).await;
    peer.event(sid, 3, Some(resync_id)).await;
    peer.event(sid, 4, Some(resync_id)).await;
    peer.event(sid, 5, Some(resync_id)).await;
    peer.send(RunnerToServer::ResyncResult {
        epoch: None,
        id: resync_id,
        session_id: sid,
        status: ResyncStatus::Replayed,
        last_seq: 5,
    })
    .await;
    peer.event(sid, 6, None).await;
    assert_eq!(next_seq(&mut rx).await, (3, true));
    assert_eq!(next_seq(&mut rx).await, (4, true));
    assert_eq!(next_seq(&mut rx).await, (5, true));
    assert_eq!(next_seq(&mut rx).await, (6, false));
    assert_eq!(client.last_seq(sid), Some(6));
    client.shutdown().await;
}

#[tokio::test]
async fn a_gap_result_is_reported_and_the_client_follows_new_events() {
    let server = Server::new().await;
    let (client, mut rx) = RunnerClient::spawn(server.config());
    let mut peer = server.accept().await;
    connected(&mut rx).await;
    let sid = SessionId::new();
    let c = client.clone();
    let call = tokio::spawn(async move { c.resync(sid, 0).await });
    let id = match peer.request().await {
        ServerToRunner::Resync { id, .. } => id,
        other => panic!("unexpected {other:?}"),
    };
    peer.send(RunnerToServer::ResyncResult {
        epoch: None,
        id,
        session_id: sid,
        status: ResyncStatus::Gap,
        last_seq: 50,
    })
    .await;
    let outcome = call.await.unwrap().unwrap();
    assert_eq!(outcome.status, ResyncStatus::Gap);
    loop {
        if let ClientEvent::Gap { last_seq, .. } = next(&mut rx).await {
            assert_eq!(last_seq, 50);
            break;
        }
    }
    peer.event(sid, 51, None).await;
    assert_eq!(next_seq(&mut rx).await, (51, false));
    client.shutdown().await;
}

#[tokio::test]
async fn tracked_sessions_resync_after_connect_and_unknown_ones_reset() {
    let server = Server::new().await;
    let known = SessionId::new();
    let lost = SessionId::new();
    let (client, mut rx) = RunnerClient::spawn(server.config());
    client.track_session(known, 3);
    client.track_session(lost, 9);
    let mut peer = server.accept().await;
    let mut seen = std::collections::HashMap::new();
    for _ in 0..2 {
        match peer.request().await {
            ServerToRunner::Resync {
                id,
                session_id,
                since_seq,
                ..
            } => {
                seen.insert(session_id, since_seq);
                if session_id == known {
                    peer.event(known, 4, Some(id)).await;
                    peer.send(RunnerToServer::ResyncResult {
                        epoch: None,
                        id,
                        session_id,
                        status: ResyncStatus::Replayed,
                        last_seq: 4,
                    })
                    .await;
                } else {
                    peer.send(RunnerToServer::Error {
                        id: Some(id),
                        code: "unknown_session".into(),
                        message: "no".into(),
                    })
                    .await;
                }
            }
            other => panic!("unexpected {other:?}"),
        }
    }
    assert_eq!(seen[&known], 3);
    assert_eq!(seen[&lost], 9);
    // The two events can come in either order.
    let (mut got_event, mut got_unknown) = (false, false);
    while !(got_event && got_unknown) {
        match next(&mut rx).await {
            ClientEvent::SessionEvent { seq, replay, .. } => {
                assert_eq!((seq, replay), (4, true));
                got_event = true;
            }
            ClientEvent::SessionUnknown { session_id } => {
                assert_eq!(session_id, lost);
                got_unknown = true;
            }
            _ => {}
        }
    }
    assert_eq!(client.last_seq(lost), Some(0), "the seq is reset");
    client.shutdown().await;
}

#[tokio::test]
async fn a_slow_reader_gets_every_event_once_and_in_order() {
    let server = Server::new().await;
    let mut config = server.config();
    config.event_queue = 2;
    let (client, mut rx) = RunnerClient::spawn(config);
    let mut peer = server.accept().await;
    connected(&mut rx).await;
    let sid = SessionId::new();
    client.track_session(sid, 0);
    // The reader does not read yet. The queue holds 2 events.
    for seq in 1..=10 {
        peer.event(sid, seq, None).await;
    }
    // Serve resync requests from a store of 10 events.
    let server_task = tokio::spawn(async move {
        loop {
            if let ServerToRunner::Resync {
                id,
                session_id,
                since_seq,
                ..
            } = peer.request().await
            {
                {
                    for seq in since_seq + 1..=10 {
                        peer.event(session_id, seq, Some(id)).await;
                    }
                    peer.send(RunnerToServer::ResyncResult {
                        epoch: None,
                        id,
                        session_id,
                        status: ResyncStatus::Replayed,
                        last_seq: 10,
                    })
                    .await;
                }
            }
        }
    });
    tokio::time::sleep(Duration::from_millis(300)).await;
    let mut got = Vec::new();
    while got.last().is_none_or(|(s, _)| *s < 10) {
        got.push(next_seq(&mut rx).await);
        // Read slowly at first.
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    let seqs: Vec<u64> = got.iter().map(|(s, _)| *s).collect();
    assert_eq!(seqs, (1..=10).collect::<Vec<_>>());
    server_task.abort();
    client.shutdown().await;
}

#[tokio::test]
async fn control_events_survive_a_full_channel() {
    let server = Server::new().await;
    let mut config = server.config();
    config.event_queue = 2;
    let (client, mut rx) = RunnerClient::spawn(config);
    let mut peer = server.accept().await;
    connected(&mut rx).await;
    let sid = SessionId::new();
    client.track_session(sid, 0);
    // Fill the channel with states. Then send a UI request and a gap result.
    for n in 0..6 {
        peer.send(RunnerToServer::SessionState {
            epoch: None,
            session_id: sid,
            status: perry_protocol::SessionStatus::Running,
            process_alive: true,
            last_seq: n,
        })
        .await;
    }
    peer.send(RunnerToServer::UiRequest {
        session_id: sid,
        request: json!({"id": "r1"}),
    })
    .await;
    tokio::time::sleep(Duration::from_millis(300)).await;
    let mut saw_request = false;
    while !saw_request {
        if let ClientEvent::UiRequest { request, .. } = next(&mut rx).await {
            assert_eq!(request["id"], "r1");
            saw_request = true;
        }
    }
    client.shutdown().await;
}

#[tokio::test]
async fn a_state_with_a_newer_seq_triggers_a_resync() {
    let server = Server::new().await;
    let (client, mut rx) = RunnerClient::spawn(server.config());
    let mut peer = server.accept().await;
    connected(&mut rx).await;
    let sid = SessionId::new();
    client.track_session(sid, 2);
    // The runner says that it is at seq 5, but the client has seq 2.
    peer.send(RunnerToServer::SessionState {
        epoch: None,
        session_id: sid,
        status: perry_protocol::SessionStatus::Idle,
        process_alive: true,
        last_seq: 5,
    })
    .await;
    match peer.request().await {
        ServerToRunner::Resync {
            session_id,
            since_seq,
            ..
        } => assert_eq!((session_id, since_seq), (sid, 2)),
        other => panic!("unexpected {other:?}"),
    }
    client.shutdown().await;
}

impl Peer {
    async fn event_in(&mut self, sid: SessionId, epoch: &str, seq: u64) {
        self.send(RunnerToServer::SessionEvent {
            epoch: Some(epoch.to_owned()),
            session_id: sid,
            seq,
            event: json!({"type": "e", "n": seq}),
            replay_of: None,
        })
        .await;
    }
}

async fn next_event(rx: &mut Receiver<ClientEvent>) -> (Option<String>, u64) {
    loop {
        if let ClientEvent::SessionEvent { epoch, seq, .. } = next(rx).await {
            return (epoch, seq);
        }
    }
}

/// A new epoch resets the tracked `seq`. The client does not guess from the numbers.
/// The events of the new epoch start at 1 although the client had seen a higher `seq`.
#[tokio::test]
async fn a_new_epoch_resets_the_tracked_seq() {
    let server = Server::new().await;
    let (client, mut rx) = RunnerClient::spawn(server.config());
    let mut peer = server.accept().await;
    connected(&mut rx).await;
    let sid = SessionId::new();
    client.track_session(sid, 0);

    for seq in 1..=3 {
        peer.event_in(sid, "a", seq).await;
    }
    for seq in 1..=3 {
        assert_eq!(next_event(&mut rx).await, (Some("a".into()), seq));
    }
    assert_eq!(client.tracked_epoch(sid).as_deref(), Some("a"));

    // A new epoch with a low `seq` is new, not a duplicate.
    peer.event_in(sid, "b", 1).await;
    peer.event_in(sid, "b", 2).await;
    assert_eq!(next_event(&mut rx).await, (Some("b".into()), 1));
    assert_eq!(next_event(&mut rx).await, (Some("b".into()), 2));
    assert_eq!(client.last_seq(sid), Some(2));
    assert_eq!(client.tracked_epoch(sid).as_deref(), Some("b"));

    // A duplicate in the same epoch is still dropped.
    peer.event_in(sid, "b", 2).await;
    peer.event_in(sid, "b", 3).await;
    assert_eq!(next_event(&mut rx).await, (Some("b".into()), 3));
    client.shutdown().await;
}

/// A message without an epoch (an older runner) never counts as a change of epoch.
#[tokio::test]
async fn a_missing_epoch_is_not_a_change() {
    let server = Server::new().await;
    let (client, mut rx) = RunnerClient::spawn(server.config());
    let mut peer = server.accept().await;
    connected(&mut rx).await;
    let sid = SessionId::new();
    client.track_session(sid, 0);
    peer.event_in(sid, "a", 1).await;
    peer.event(sid, 2, None).await;
    peer.event(sid, 2, None).await;
    peer.event_in(sid, "a", 3).await;
    assert_eq!(next_event(&mut rx).await.1, 1);
    assert_eq!(next_event(&mut rx).await.1, 2);
    assert_eq!(next_event(&mut rx).await.1, 3);
    assert_eq!(client.tracked_epoch(sid).as_deref(), Some("a"));
    client.shutdown().await;
}

/// A late replay of an old epoch must not reset the tracking of the new epoch.
#[tokio::test]
async fn a_late_replay_of_an_old_epoch_does_not_reset_the_new_epoch() {
    let server = Server::new().await;
    let (client, mut rx) = RunnerClient::spawn(server.config());
    let mut peer = server.accept().await;
    connected(&mut rx).await;
    let sid = SessionId::new();
    client.track_session(sid, 0);
    peer.event_in(sid, "a", 1).await;
    assert_eq!(next_event(&mut rx).await, (Some("a".into()), 1));
    // A jump starts a resync in epoch a.
    peer.event_in(sid, "a", 4).await;
    let resync_id = match peer.request().await {
        ServerToRunner::Resync { id, .. } => id,
        other => panic!("unexpected {other:?}"),
    };
    // The runner restarts: a live event of epoch b ends that resync.
    peer.event_in(sid, "b", 1).await;
    assert_eq!(next_event(&mut rx).await, (Some("b".into()), 1));
    // The old replay arrives late. It must change nothing.
    peer.send(RunnerToServer::SessionEvent {
        epoch: Some("a".into()),
        session_id: sid,
        seq: 2,
        event: json!({"type": "e", "n": 2}),
        replay_of: Some(resync_id),
    })
    .await;
    peer.send(RunnerToServer::ResyncResult {
        id: resync_id,
        session_id: sid,
        status: ResyncStatus::Replayed,
        last_seq: 4,
        epoch: Some("a".into()),
    })
    .await;
    peer.event_in(sid, "b", 2).await;
    assert_eq!(next_event(&mut rx).await, (Some("b".into()), 2));
    assert_eq!(client.tracked_epoch(sid).as_deref(), Some("b"));
    assert_eq!(client.last_seq(sid), Some(2));
    client.shutdown().await;
}
