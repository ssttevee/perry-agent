//! Terminal tests with a real PTY and `/bin/sh`. No network.

use std::sync::Arc;
use std::time::Duration;

use perry_protocol::{SessionId, TerminalExitReason, TerminalId};
use perry_runner::terminal::{
    Replay, Shell, Subscription, TerminalConfig, TerminalError, TerminalEvent, Terminals,
};
use tokio::sync::broadcast::error::RecvError;

fn config() -> TerminalConfig {
    TerminalConfig {
        shell: Shell {
            program: "/bin/sh".to_owned(),
            args: Vec::new(),
        },
        replay_bytes: 4 * 1024 * 1024,
        idle_timeout: Duration::from_secs(3600),
    }
}

fn tid() -> TerminalId {
    TerminalId::new()
}

fn open(terminals: &Arc<Terminals>, cols: u16, rows: u16) -> Result<TerminalId, TerminalError> {
    let id = tid();
    terminals.open(id, SessionId::new(), std::path::Path::new("/"), cols, rows)?;
    Ok(id)
}

/// The bytes of a terminal, in order, with the offset check.
struct Stream {
    sub: Subscription,
    bytes: Vec<u8>,
    start: u64,
    exit: Option<(Option<i32>, TerminalExitReason)>,
}

impl Stream {
    fn new(replay: Replay, sub: Subscription) -> Self {
        Self {
            sub,
            bytes: replay.data,
            start: replay.offset,
            exit: None,
        }
    }

    fn text(&self) -> String {
        String::from_utf8_lossy(&self.bytes).into_owned()
    }

    /// Read events until `pred` is true for the text. Fails after 10 seconds.
    async fn until(&mut self, pred: impl Fn(&str) -> bool) {
        let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
        while !pred(&self.text()) {
            let left = deadline.saturating_duration_since(tokio::time::Instant::now());
            match tokio::time::timeout(left, self.sub.events.recv()).await {
                Ok(Ok(TerminalEvent::Output { offset, data })) => {
                    assert_eq!(offset, self.start + self.bytes.len() as u64, "offset jump");
                    self.bytes.extend_from_slice(&data);
                }
                Ok(Ok(TerminalEvent::Resize { .. })) => {}
                Ok(Ok(TerminalEvent::Exited { code, reason })) => {
                    self.exit = Some((code, reason));
                    return;
                }
                Ok(Err(RecvError::Lagged(n))) => panic!("lagged by {n}"),
                Ok(Err(RecvError::Closed)) => return,
                Err(_) => panic!("timeout; output so far: {:?}", self.text()),
            }
        }
    }

    async fn until_exit(&mut self) -> (Option<i32>, TerminalExitReason) {
        while self.exit.is_none() {
            self.until(|_| false).await;
            if self.exit.is_none() {
                break;
            }
        }
        self.exit.expect("the terminal exits")
    }
}

fn watch(terminals: &Arc<Terminals>, id: TerminalId) -> Stream {
    let (replay, sub) = terminals.subscribe(id).unwrap();
    Stream::new(replay, sub)
}

#[tokio::test]
async fn echo_and_exit_code() {
    let terminals = Terminals::new(config());
    let id = open(&terminals, 80, 24).unwrap();
    let mut s = watch(&terminals, id);
    terminals.input(id, b"echo hello-$((40+2))\n").unwrap();
    s.until(|t| t.contains("hello-42\r\n")).await;
    terminals.input(id, b"exit 7\n").unwrap();
    let (code, reason) = s.until_exit().await;
    assert_eq!(code, Some(7));
    assert_eq!(reason, TerminalExitReason::Exited);
    // The runner forgets an ended terminal.
    assert_eq!(
        terminals.input(id, b"x").unwrap_err().code,
        "unknown_terminal"
    );
}

/// Regression: a watcher that got `Exited` used to be able to find the
/// terminal still in the map (the entry was removed after the event).
#[tokio::test]
async fn an_ended_terminal_is_unknown_when_the_exit_event_arrives() {
    let terminals = Terminals::new(config());
    for _ in 0..20 {
        let id = open(&terminals, 80, 24).unwrap();
        let mut s = watch(&terminals, id);
        terminals.input(id, b"exit 3\n").unwrap();
        let (code, _) = s.until_exit().await;
        assert_eq!(code, Some(3));
        assert_eq!(
            terminals.input(id, b"x").unwrap_err().code,
            "unknown_terminal"
        );
    }
}

#[tokio::test]
async fn resize_and_limits() {
    let terminals = Terminals::new(config());
    let id = open(&terminals, 80, 24).unwrap();
    let mut s = watch(&terminals, id);
    terminals.input(id, b"stty size\n").unwrap();
    s.until(|t| t.contains("24 80\r\n")).await;
    terminals.resize(id, 100, 30).unwrap();
    terminals.input(id, b"stty size\n").unwrap();
    s.until(|t| t.contains("30 100\r\n")).await;

    for (cols, rows) in [(1, 10), (501, 10), (80, 0), (80, 201)] {
        assert_eq!(
            terminals.resize(id, cols, rows).unwrap_err().code,
            "invalid_size"
        );
        assert_eq!(
            open(&terminals, cols, rows).unwrap_err().code,
            "invalid_size"
        );
    }
    terminals.resize(id, 2, 1).unwrap();
    terminals.resize(id, 500, 200).unwrap();
    terminals.close(id, TerminalExitReason::Closed);
}

#[tokio::test]
async fn a_shell_starts_in_the_given_directory() {
    let dir = tempfile::tempdir().unwrap();
    let want = dir.path().canonicalize().unwrap();
    let terminals = Terminals::new(config());
    let id = tid();
    terminals
        .open(id, SessionId::new(), dir.path(), 80, 24)
        .unwrap();
    let mut s = watch(&terminals, id);
    terminals.input(id, b"pwd -P\n").unwrap();
    let want_line = format!("{}\r\n", want.display());
    s.until(|t| t.contains(&want_line)).await;
    terminals.close(id, TerminalExitReason::Closed);
    let missing = terminals.open(
        tid(),
        SessionId::new(),
        std::path::Path::new("/no/such/dir"),
        80,
        24,
    );
    assert_eq!(missing.unwrap_err().code, "spawn_failed");
}

#[tokio::test]
async fn replay_after_the_buffer_wraps_starts_after_a_new_line() {
    let mut c = config();
    c.replay_bytes = 1024;
    let terminals = Terminals::new(c);
    let id = open(&terminals, 80, 24).unwrap();
    let mut s = watch(&terminals, id);
    assert_eq!(s.start, 0);
    terminals
        .input(
            id,
            b"i=0; while [ $i -lt 400 ]; do echo line-$i; i=$((i+1)); done; echo done-$((6*7))\n",
        )
        .unwrap();
    s.until(|t| t.contains("done-42\r\n")).await;

    let (replay, _sub) = terminals.subscribe(id).unwrap();
    assert!(replay.offset > 0, "the buffer dropped old bytes");
    let full = &s.bytes;
    assert_eq!(
        full[replay.offset as usize - 1],
        b'\n',
        "starts after a new line"
    );
    // The shell can print its prompt after the last line that the test read.
    let seen = full.len() - replay.offset as usize;
    assert_eq!(&full[replay.offset as usize..], &replay.data[..seen]);
    assert!(replay.data.len() <= 1024);
    assert!(replay.data.starts_with(b"line-"));
}

#[tokio::test]
async fn replay_without_a_new_line_in_the_kept_bytes_is_empty_at_the_end() {
    let mut c = config();
    c.replay_bytes = 64;
    let terminals = Terminals::new(c);
    let id = open(&terminals, 500, 24).unwrap();
    let mut s = watch(&terminals, id);
    // One long line without a new line: 300 characters.
    terminals
        .input(id, b"printf 'x%.0s' $(seq 1 300); printf 'EN%s' D\n")
        .unwrap();
    s.until(|t| t.contains("END")).await;
    let (replay, _sub) = terminals.subscribe(id).unwrap();
    let end = s.start + s.bytes.len() as u64;
    assert!(replay.offset > 0);
    // The kept bytes hold a new line only if the shell printed one at the end.
    if replay.data.is_empty() {
        // The shell can print its prompt after the test read "END", so the runner can be ahead.
        assert!(replay.offset >= end, "{} < {end}", replay.offset);
    } else {
        assert_eq!(s.bytes[replay.offset as usize - 1], b'\n');
    }
}

#[tokio::test]
async fn no_byte_is_lost_or_doubled_across_the_replay_handoff() {
    let terminals = Terminals::new(config());
    let id = open(&terminals, 80, 24).unwrap();
    let mut reference = watch(&terminals, id);
    terminals
        .input(
            id,
            b"i=0; while [ $i -lt 3000 ]; do echo handoff-$i; i=$((i+1)); done; echo handoff-$((6*7))\n",
        )
        .unwrap();
    // Take late watchers while the output runs.
    let mut late = Vec::new();
    for _ in 0..8 {
        tokio::time::sleep(Duration::from_millis(5)).await;
        late.push(watch(&terminals, id));
    }
    reference.until(|t| t.contains("handoff-42\r\n")).await;
    for mut w in late {
        w.until(|t| t.contains("handoff-42\r\n")).await;
        let from = w.start as usize;
        let want = &reference.bytes[from..];
        let common = w.bytes.iter().zip(want).take_while(|(a, b)| a == b).count();
        assert!(
            w.bytes.len() >= want.len() && w.bytes[..want.len()] == *want,
            "offset {from}: lengths {} and {}, first difference at {common}",
            w.bytes.len(),
            want.len()
        );
    }
}

#[tokio::test]
async fn a_replay_for_a_watcher_does_not_break_its_live_stream() {
    let terminals = Terminals::new(config());
    let id = open(&terminals, 80, 24).unwrap();
    let mut s = watch(&terminals, id);
    terminals.input(id, b"echo first-part\n").unwrap();
    s.until(|t| t.contains("first-part\r\n")).await;
    let replay = terminals.replay(id).unwrap();
    assert_eq!(replay.offset, 0);
    assert!(replay.data.len() >= s.bytes.len());
    terminals.input(id, b"echo second-part\n").unwrap();
    s.until(|t| t.contains("second-part\r\n")).await;
}

#[tokio::test]
async fn redraw_sends_sigwinch_after_a_replay() {
    let terminals = Terminals::new(config());
    let id = open(&terminals, 80, 24).unwrap();
    let mut s = watch(&terminals, id);
    terminals
        .input(
            id,
            b"set +m; trap 'echo got-winch' WINCH; echo ready-$((6*7)); while :; do sleep 0.05; done\n",
        )
        .unwrap();
    s.until(|t| t.contains("ready-42\r\n")).await;
    // The size does not change. The runner still signals the shell.
    let _ = terminals.replay(id).unwrap();
    s.until(|t| t.contains("got-winch\r\n")).await;
    terminals.close(id, TerminalExitReason::Closed);
    let (_, reason) = s.until_exit().await;
    assert_eq!(reason, TerminalExitReason::Closed);
}

#[tokio::test]
async fn close_and_session_close_end_the_shell() {
    let terminals = Terminals::new(config());
    let session = SessionId::new();
    let a = tid();
    let b = tid();
    let other = tid();
    for id in [a, b] {
        terminals
            .open(id, session, std::path::Path::new("/"), 80, 24)
            .unwrap();
    }
    terminals
        .open(other, SessionId::new(), std::path::Path::new("/"), 80, 24)
        .unwrap();
    let mut sa = watch(&terminals, a);
    let mut sb = watch(&terminals, b);
    terminals.close_session(session);
    assert_eq!(sa.until_exit().await.1, TerminalExitReason::SessionArchived);
    assert_eq!(sb.until_exit().await.1, TerminalExitReason::SessionArchived);
    assert!(
        terminals.ids().contains(&other),
        "other sessions are not touched"
    );
    // A close of an unknown terminal is not an error.
    terminals.close(a, TerminalExitReason::Closed);
    terminals.close(other, TerminalExitReason::Closed);
}

#[tokio::test]
async fn a_terminal_without_a_watcher_ends_after_the_idle_time() {
    let mut c = config();
    c.idle_timeout = Duration::from_millis(300);
    let terminals = Terminals::new(c);
    // No watcher from the start.
    let lonely = open(&terminals, 80, 24).unwrap();
    // A watcher keeps its terminal open for longer than the timeout.
    let kept = open(&terminals, 80, 24).unwrap();
    let s = watch(&terminals, kept);
    tokio::time::sleep(Duration::from_millis(700)).await;
    assert!(
        !terminals.ids().contains(&lonely),
        "the idle terminal ended"
    );
    assert!(terminals.ids().contains(&kept));
    assert_eq!(terminals.watchers(kept), Some(1));
    // The end of the watch starts the timer again, with a new time.
    drop(s.sub);
    assert_eq!(terminals.watchers(kept), Some(0));
    tokio::time::sleep(Duration::from_millis(150)).await;
    assert!(
        terminals.ids().contains(&kept),
        "the timer starts at the last watcher"
    );
    let (_replay, sub) = terminals.subscribe(kept).unwrap();
    tokio::time::sleep(Duration::from_millis(400)).await;
    assert!(
        terminals.ids().contains(&kept),
        "a new watcher cancels the old timer"
    );
    drop(sub);
    tokio::time::sleep(Duration::from_millis(900)).await;
    assert!(!terminals.ids().contains(&kept));
}

#[tokio::test]
async fn a_shell_that_ignores_sighup_is_killed() {
    let terminals = Terminals::new(config());
    let id = open(&terminals, 80, 24).unwrap();
    let mut s = watch(&terminals, id);
    terminals
        .input(
            id,
            b"set +m; trap '' HUP; echo ignor$((1+1)); while :; do sleep 0.05; done\n",
        )
        .unwrap();
    s.until(|t| t.contains("ignor2\r\n")).await;
    terminals.close(id, TerminalExitReason::Timeout);
    let (code, reason) = s.until_exit().await;
    assert_eq!(reason, TerminalExitReason::Timeout);
    assert_eq!(code, None, "the shell died from a signal");
}

/// Regression (WI-054): a non-ASCII character that the user types must reach the shell as one
/// character. A shell in a non-UTF-8 locale (bash 3.2 of macOS, or bash in a container without
/// `LANG`) reads its bytes as meta keys and garbles the line. The test uses the locale of the
/// test process, so it only proves the fix on a host with a non-UTF-8 locale (run it with
/// `env -u LANG -u LC_ALL -u LC_CTYPE`). `locale_tests` in `terminal.rs` covers the rule.
#[tokio::test]
async fn a_non_ascii_character_reaches_the_shell_whole() {
    let Some(bash) = ["/bin/bash", "/usr/bin/bash"]
        .into_iter()
        .find(|p| std::path::Path::new(p).exists())
    else {
        return;
    };
    let mut cfg = config();
    cfg.shell = Shell {
        program: bash.to_owned(),
        args: vec!["--norc".to_owned(), "--noprofile".to_owned()],
    };
    let terminals = Terminals::new(cfg);
    let id = open(&terminals, 80, 24).unwrap();
    let mut s = watch(&terminals, id);
    // The text of a user: ASCII, box-drawing, Japanese, an emoji, in one line and in pieces.
    terminals.input(id, "echo x│y".as_bytes()).unwrap();
    terminals.input(id, "日本".as_bytes()).unwrap();
    terminals.input(id, "😀\n".as_bytes()).unwrap();
    // The output line starts after "\r\n", or after "\x1b[?2004l\r" when bash 5 uses bracketed
    // paste. The echo of the command line has "echo " before the text, so it does not match.
    s.until(|t| t.contains("\nx│y日本😀\r\n") || t.contains("\rx│y日本😀\r\n"))
        .await;
}

/// Read events until the output holds `text`. Returns the resizes with their offsets.
/// Read events until `text` is in the output. `start` is the offset of the first live byte:
/// the end of the replay, which is `replay.offset + replay.data.len()`. Returns the resizes.
async fn events_until(sub: &mut Subscription, start: u64, text: &str) -> Vec<(u64, u16, u16)> {
    let mut bytes = Vec::new();
    let mut resizes = Vec::new();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    while !String::from_utf8_lossy(&bytes).contains(text) {
        let left = deadline.saturating_duration_since(tokio::time::Instant::now());
        match tokio::time::timeout(left, sub.events.recv())
            .await
            .expect("timeout")
            .expect("event")
        {
            TerminalEvent::Output { offset, data } => {
                assert_eq!(offset, start + bytes.len() as u64);
                bytes.extend_from_slice(&data);
            }
            TerminalEvent::Resize { offset, cols, rows } => {
                assert_eq!(offset, start + bytes.len() as u64, "in order with output");
                resizes.push((offset, cols, rows));
            }
            TerminalEvent::Exited { .. } => panic!("exit"),
        }
    }
    resizes
}

#[tokio::test]
async fn the_replay_has_the_start_size_and_the_resizes_at_their_offsets() {
    let terminals = Terminals::new(config());
    let id = open(&terminals, 80, 24).unwrap();
    let (replay, mut sub) = terminals.subscribe(id).unwrap();
    assert_eq!((replay.start_size.cols, replay.start_size.rows), (80, 24));
    assert!(replay.resizes.is_empty());
    terminals.input(id, b"echo one-$((6*7))\n").unwrap();
    let mut seen = Vec::new();
    // Wait for the output of the first command, then resize.
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    while !String::from_utf8_lossy(&seen).contains("one-42\r\n") {
        let left = deadline.saturating_duration_since(tokio::time::Instant::now());
        if let TerminalEvent::Output { data, .. } = tokio::time::timeout(left, sub.events.recv())
            .await
            .expect("timeout")
            .expect("event")
        {
            seen.extend_from_slice(&data);
        }
    }
    terminals.resize(id, 100, 30).unwrap();
    // The same size again changes nothing.
    terminals.resize(id, 100, 30).unwrap();
    terminals.input(id, b"echo two-$((6*7))\n").unwrap();
    let mut resizes = Vec::new();
    let mut total = replay.offset + replay.data.len() as u64 + seen.len() as u64;
    while !String::from_utf8_lossy(&seen).contains("two-42\r\n") {
        let left = deadline.saturating_duration_since(tokio::time::Instant::now());
        match tokio::time::timeout(left, sub.events.recv())
            .await
            .expect("timeout")
            .expect("event")
        {
            TerminalEvent::Output { data, .. } => {
                total += data.len() as u64;
                seen.extend_from_slice(&data);
            }
            TerminalEvent::Resize { offset, cols, rows } => resizes.push((offset, cols, rows)),
            TerminalEvent::Exited { .. } => panic!("exit"),
        }
    }
    assert_eq!(resizes.len(), 1, "one event for one change");
    assert_eq!((resizes[0].1, resizes[0].2), (100, 30));
    assert!(resizes[0].0 <= total);
    let (late, _sub) = terminals.subscribe(id).unwrap();
    assert_eq!((late.start_size.cols, late.start_size.rows), (80, 24));
    assert_eq!(
        late.resizes
            .iter()
            .map(|r| (r.offset, r.cols, r.rows))
            .collect::<Vec<_>>(),
        resizes
    );
    terminals.close(id, TerminalExitReason::Closed);
}

#[tokio::test]
async fn the_ring_trim_keeps_the_size_at_the_replay_start() {
    let mut c = config();
    c.replay_bytes = 1024;
    let terminals = Terminals::new(c);
    let id = open(&terminals, 80, 24).unwrap();
    let (replay, mut sub) = terminals.subscribe(id).unwrap();
    terminals.resize(id, 100, 30).unwrap();
    terminals
        .input(
            id,
            b"i=0; while [ $i -lt 400 ]; do echo line-$i; i=$((i+1)); done; echo done-$((6*7))\n",
        )
        .unwrap();
    let live_start = replay.offset + replay.data.len() as u64;
    let resizes = events_until(&mut sub, live_start, "done-42\r\n").await;
    assert_eq!(resizes.len(), 1);
    let (late, _sub) = terminals.subscribe(id).unwrap();
    assert!(
        late.offset > resizes[0].0,
        "the ring dropped the resize point"
    );
    assert_eq!((late.start_size.cols, late.start_size.rows), (100, 30));
    assert!(late.resizes.is_empty());
    terminals.close(id, TerminalExitReason::Closed);
}

#[tokio::test]
async fn live_events_start_at_the_end_of_the_replay() {
    let terminals = Terminals::new(config());
    let id = open(&terminals, 80, 24).unwrap();
    // Make the shell write output and wait for it, so that the output is in the replay and not
    // in the stream. A command gives output even when the prompt of the shell is empty.
    terminals.input(id, b"echo ready\n").unwrap();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    while terminals.replay(id).unwrap().data.is_empty() {
        assert!(tokio::time::Instant::now() < deadline, "no output");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let (replay, mut sub) = terminals.subscribe(id).unwrap();
    assert!(!replay.data.is_empty());
    terminals.resize(id, 100, 30).unwrap();
    terminals.input(id, b"echo live-$((6*7))\n").unwrap();
    let live_start = replay.offset + replay.data.len() as u64;
    let resizes = events_until(&mut sub, live_start, "live-42\r\n").await;
    assert_eq!(resizes.len(), 1);
    // The resize is at or after the end of the replay, in order with the output.
    assert!(resizes[0].0 >= live_start);
    terminals.close(id, TerminalExitReason::Closed);
}
