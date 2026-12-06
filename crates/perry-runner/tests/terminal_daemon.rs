//! Terminals over the runner protocol: the daemon runs in-process, the `RunnerClient` talks
//! to it over a real WebSocket. Real PTY with `/bin/sh`. No network.
#![cfg(feature = "client")]

use std::time::Duration;

use perry_protocol::{SessionId, TerminalExitReason, TerminalId};
use perry_runner::client::{ClientConfig, ClientError, ClientEvent, RunnerClient};
use perry_runner::terminal::{Shell, TerminalConfig};
use perry_runner::{Daemon, DaemonConfig};
use tempfile::TempDir;
use tokio::sync::mpsc::Receiver;

const TOKEN: &str = "test-token-123";

struct Fixture {
    _dir: TempDir,
    daemon: Daemon,
    client: RunnerClient,
    events: Receiver<ClientEvent>,
    addr: std::net::SocketAddr,
}

async fn fixture() -> Fixture {
    let dir = TempDir::new().unwrap();
    let mut config = DaemonConfig::new(TOKEN, dir.path());
    config.ssh_root = dir.path().join("ssh");
    config.terminal = TerminalConfig {
        shell: Shell {
            program: "/bin/sh".to_owned(),
            args: Vec::new(),
        },
        replay_bytes: 1 << 20,
        idle_timeout: Duration::from_secs(3600),
    };
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let daemon = Daemon::new(config);
    let d = daemon.clone();
    tokio::spawn(async move {
        let _ = d.serve(listener).await;
    });
    let (client, events) = connect(addr).await;
    Fixture {
        _dir: dir,
        daemon,
        client,
        events,
        addr,
    }
}

async fn connect(addr: std::net::SocketAddr) -> (RunnerClient, Receiver<ClientEvent>) {
    let mut config = ClientConfig::new(format!("ws://{addr}"), TOKEN);
    config.connect_timeout = Duration::from_secs(5);
    RunnerClient::connect(config).await.unwrap()
}

/// Collect terminal output until `pred` is true. Checks that the offsets are contiguous.
async fn read_until(
    events: &mut Receiver<ClientEvent>,
    id: TerminalId,
    start: u64,
    bytes: &mut Vec<u8>,
    pred: impl Fn(&str) -> bool,
) -> Option<(Option<i32>, TerminalExitReason)> {
    while !pred(&String::from_utf8_lossy(bytes)) {
        let event = tokio::time::timeout(Duration::from_secs(10), events.recv())
            .await
            .expect("an event in time")
            .expect("the channel is open");
        match event {
            ClientEvent::TerminalOutput {
                terminal_id,
                offset,
                data,
            } if terminal_id == id => {
                let end = start + bytes.len() as u64;
                if offset + data.len() as u64 <= end {
                    continue; // already in the replay
                }
                assert!(offset <= end, "a hole in the output: {offset} after {end}");
                bytes.extend_from_slice(&data[(end - offset) as usize..]);
            }
            ClientEvent::TerminalExited {
                terminal_id,
                code,
                reason,
            } if terminal_id == id => return Some((code, reason)),
            _ => {}
        }
    }
    None
}

/// Wait for the exit of one terminal. Output of any terminal is skipped on
/// purpose: this helper does not check offsets, so output of the other
/// terminal that arrives first cannot break a later `read_until`.
async fn read_exit(
    events: &mut Receiver<ClientEvent>,
    id: TerminalId,
) -> (Option<i32>, TerminalExitReason) {
    loop {
        let event = tokio::time::timeout(Duration::from_secs(10), events.recv())
            .await
            .expect("an event in time")
            .expect("the channel is open");
        if let ClientEvent::TerminalExited {
            terminal_id,
            code,
            reason,
        } = event
            && terminal_id == id
        {
            return (code, reason);
        }
    }
}

#[tokio::test]
async fn open_subscribe_input_output_and_exit() {
    let mut f = fixture().await;
    let (id, session) = (TerminalId::new(), SessionId::new());
    f.client
        .terminal_open(id, session, "/".into(), 80, 24)
        .await
        .unwrap();
    let replay = f.client.terminal_subscribe(id).await.unwrap();
    assert_eq!(replay.offset, 0);
    let mut bytes = replay.data;
    f.client
        .terminal_input(id, b"echo via-$((40+2))\n")
        .unwrap();
    read_until(&mut f.events, id, 0, &mut bytes, |t| {
        t.contains("via-42\r\n")
    })
    .await;
    f.client.terminal_input(id, b"exit 3\n").unwrap();
    let exit = read_until(&mut f.events, id, 0, &mut bytes, |_| false).await;
    assert_eq!(exit, Some((Some(3), TerminalExitReason::Exited)));
    let err = f.client.terminal_subscribe(id).await.unwrap_err();
    assert!(matches!(err, ClientError::Remote { code, .. } if code == "unknown_terminal"));
}

#[tokio::test]
async fn open_errors_and_resize() {
    let mut f = fixture().await;
    let (id, session) = (TerminalId::new(), SessionId::new());
    let err = f
        .client
        .terminal_open(id, session, "/".into(), 1, 24)
        .await
        .unwrap_err();
    assert!(matches!(err, ClientError::Remote { code, .. } if code == "invalid_size"));
    let err = f
        .client
        .terminal_open(id, session, "/no/such/dir".into(), 80, 24)
        .await
        .unwrap_err();
    assert!(matches!(err, ClientError::Remote { code, .. } if code == "spawn_failed"));
    f.client
        .terminal_open(id, session, "/".into(), 80, 24)
        .await
        .unwrap();
    let err = f
        .client
        .terminal_open(id, session, "/".into(), 80, 24)
        .await
        .unwrap_err();
    assert!(matches!(err, ClientError::Remote { code, .. } if code == "terminal_exists"));
    let mut bytes = f.client.terminal_subscribe(id).await.unwrap().data;
    f.client.terminal_resize(id, 120, 40).unwrap();
    f.client.terminal_input(id, b"stty size\n").unwrap();
    read_until(&mut f.events, id, 0, &mut bytes, |t| {
        t.contains("40 120\r\n")
    })
    .await;
}

#[tokio::test]
async fn a_second_subscribe_gives_a_new_replay_and_the_live_stream_goes_on() {
    let mut f = fixture().await;
    let (id, session) = (TerminalId::new(), SessionId::new());
    f.client
        .terminal_open(id, session, "/".into(), 80, 24)
        .await
        .unwrap();
    let mut bytes = f.client.terminal_subscribe(id).await.unwrap().data;
    f.client.terminal_input(id, b"echo one-$((1+0))\n").unwrap();
    read_until(&mut f.events, id, 0, &mut bytes, |t| {
        t.contains("one-1\r\n")
    })
    .await;
    let again = f.client.terminal_subscribe(id).await.unwrap();
    assert_eq!(again.offset, 0);
    assert!(again.data.len() >= bytes.len());
    f.client.terminal_input(id, b"echo two-$((1+1))\n").unwrap();
    read_until(&mut f.events, id, 0, &mut bytes, |t| {
        t.contains("two-2\r\n")
    })
    .await;
}

#[tokio::test]
async fn close_remove_session_and_unsubscribe() {
    let mut f = fixture().await;
    let session = SessionId::new();
    let (a, b) = (TerminalId::new(), TerminalId::new());
    for id in [a, b] {
        f.client
            .terminal_open(id, session, "/".into(), 80, 24)
            .await
            .unwrap();
        f.client.terminal_subscribe(id).await.unwrap();
    }
    f.client.terminal_close(a).await.unwrap();
    let exit = read_exit(&mut f.events, a).await;
    assert_eq!(exit.1, TerminalExitReason::Closed);
    // An unknown terminal is not an error for `close`.
    f.client.terminal_close(a).await.unwrap();
    // `remove_session` ends the terminals of the session.
    f.client.remove_session(session).await.unwrap();
    let exit = read_exit(&mut f.events, b).await;
    assert_eq!(exit.1, TerminalExitReason::SessionArchived);
}

#[tokio::test]
async fn terminal_list_keeps_the_data_of_open_and_forgets_ended_terminals() {
    let mut f = fixture().await;
    let session = SessionId::new();
    let (a, b) = (TerminalId::new(), TerminalId::new());
    let user = perry_protocol::UserId::new();
    f.client
        .terminal_open_with(
            a,
            session,
            "/".into(),
            80,
            24,
            perry_runner::client::TerminalOpenMeta {
                title: Some("Terminal 1".into()),
                created_by: Some(user),
                created_at: Some("2026-11-29T10:00:00Z".into()),
            },
        )
        .await
        .unwrap();
    // An older server sends no data.
    f.client
        .terminal_open(b, session, "/".into(), 80, 24)
        .await
        .unwrap();
    let list = f.client.terminal_list().await.unwrap();
    assert_eq!(list.len(), 2);
    let ta = list.iter().find(|t| t.id == a).unwrap();
    assert_eq!(ta.session_id, session);
    assert_eq!(ta.title, "Terminal 1");
    assert_eq!(ta.created_by, Some(user));
    assert_eq!(ta.created_at, "2026-11-29T10:00:00Z");
    assert!(!ta.exited);
    let tb = list.iter().find(|t| t.id == b).unwrap();
    assert_eq!((tb.title.as_str(), tb.created_by), ("", None));

    f.client.terminal_subscribe(a).await.unwrap();
    f.client.terminal_close(a).await.unwrap();
    read_exit(&mut f.events, a).await;
    let list = f.client.terminal_list().await.unwrap();
    assert_eq!(list.iter().map(|t| t.id).collect::<Vec<_>>(), vec![b]);
    f.client.terminal_close(b).await.unwrap();
}

#[tokio::test]
async fn the_watcher_count_follows_subscribe_unsubscribe_and_the_connection() {
    let f = fixture().await;
    let (id, session) = (TerminalId::new(), SessionId::new());
    f.client
        .terminal_open(id, session, "/".into(), 80, 24)
        .await
        .unwrap();
    let terminals = f.daemon_terminals();
    assert_eq!(terminals.watchers(id), Some(0));
    f.client.terminal_subscribe(id).await.unwrap();
    f.client.terminal_subscribe(id).await.unwrap(); // a second replay: still one watcher
    assert_eq!(terminals.watchers(id), Some(1));
    f.client.terminal_unsubscribe(id).await.unwrap();
    wait_for(|| terminals.watchers(id) == Some(0)).await;
    f.client.terminal_subscribe(id).await.unwrap();
    assert_eq!(terminals.watchers(id), Some(1));
    // A new connection replaces the old one. The old watch ends.
    let (other, _events) = connect(f.addr).await;
    wait_for(|| terminals.watchers(id) == Some(0)).await;
    other.terminal_subscribe(id).await.unwrap();
    assert_eq!(terminals.watchers(id), Some(1));
    other.terminal_close(id).await.unwrap();
}

#[tokio::test]
async fn the_boot_id_is_the_same_for_each_connection() {
    let mut f = fixture().await;
    let first = match f.events.recv().await {
        Some(ClientEvent::Connected { boot_id, .. }) => boot_id,
        other => panic!("{other:?}"),
    };
    let first = first.expect("the runner sends a boot id");
    let (_c, mut events) = connect(f.addr).await;
    let second = match events.recv().await {
        Some(ClientEvent::Connected { boot_id, .. }) => boot_id,
        other => panic!("{other:?}"),
    };
    assert_eq!(second.as_deref(), Some(first.as_str()));
}

async fn wait_for(cond: impl Fn() -> bool) {
    for _ in 0..200 {
        if cond() {
            return;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    panic!("the condition did not become true");
}

impl Fixture {
    fn daemon_terminals(&self) -> std::sync::Arc<perry_runner::terminal::Terminals> {
        self.daemon.terminals()
    }
}

#[tokio::test]
async fn a_new_terminal_gets_the_environment_settings_and_an_open_one_keeps_its_own() {
    let mut f = fixture().await;
    let env = |value: &str| {
        Some(std::collections::BTreeMap::from([
            (
                "MY_SETTING".to_owned(),
                format!("{value}-${{PERRY_CACHE_DIR}}"),
            ),
            ("PERRY_TEST_RESERVED".to_owned(), "x".to_owned()),
        ]))
    };
    f.client
        .sync_config(Vec::new(), Default::default(), env("one"))
        .await
        .unwrap();
    let (first, second, session) = (TerminalId::new(), TerminalId::new(), SessionId::new());
    f.client
        .terminal_open(first, session, "/".into(), 80, 24)
        .await
        .unwrap();
    let replay = f.client.terminal_subscribe(first).await.unwrap();
    let mut bytes = replay.data;
    let cache = f._dir.path().join("cache").display().to_string();
    f.client
        .terminal_input(first, b"echo [$MY_SETTING][$PERRY_TEST_RESERVED]\n")
        .unwrap();
    read_until(&mut f.events, first, 0, &mut bytes, |t| {
        t.contains(&format!("[one-{cache}][]\r\n"))
    })
    .await;
    // A change does not reach the open terminal. A new terminal gets it.
    f.client
        .sync_config(Vec::new(), Default::default(), env("two"))
        .await
        .unwrap();
    f.client
        .terminal_input(first, b"echo again-[$MY_SETTING]\n")
        .unwrap();
    read_until(&mut f.events, first, 0, &mut bytes, |t| {
        t.contains(&format!("again-[one-{cache}]\r\n"))
    })
    .await;
    f.client
        .terminal_open(second, session, "/".into(), 80, 24)
        .await
        .unwrap();
    let replay = f.client.terminal_subscribe(second).await.unwrap();
    let mut bytes = replay.data;
    f.client
        .terminal_input(second, b"echo new-[$MY_SETTING]\n")
        .unwrap();
    read_until(&mut f.events, second, 0, &mut bytes, |t| {
        t.contains(&format!("new-[two-{cache}]\r\n"))
    })
    .await;
}
