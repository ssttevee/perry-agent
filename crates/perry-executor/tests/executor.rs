//! Tests of the executor against a fake server in the same process.
#![cfg(unix)]

mod common;

use std::os::unix::fs::PermissionsExt;
use std::time::{Duration, Instant};

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use common::*;
use perry_executor::config::{self, Config};
use perry_executor::enroll::{EnrollOptions, enroll};
use perry_executor::tls::TlsOptions;
use perry_protocol::TerminalExitReason;
use perry_protocol::TerminalId;
use perry_protocol::executor::{ExecutorToServer, ServerToExecutor};

fn read(path: std::path::PathBuf) -> String {
    std::fs::read_to_string(path).unwrap()
}

#[tokio::test]
async fn enroll_stores_key_and_config() {
    let fake = Fake::start().await;
    let dir = tempfile::tempdir().unwrap();
    let opts = EnrollOptions {
        url: fake.url.clone(),
        token: TOKEN.into(),
        name: Some("mac".into()),
        root: Some(dir.path().join("root")),
        tls: TlsOptions::default(),
        shell: None,
    };
    let cfg = enroll(dir.path(), &opts).await.unwrap();
    assert_eq!(cfg.name, "mac");
    assert_eq!(Config::load(dir.path()).unwrap(), cfg);
    let key = config::load_key(dir.path()).unwrap();
    let (id, public, request) = fake.state.lock().unwrap().enrolled.clone().unwrap();
    assert_eq!(id, cfg.executor_id);
    assert_eq!(public.to_bytes(), key.verifying_key().to_bytes());
    assert_eq!(request.capabilities.os, std::env::consts::OS);
    let mode = std::fs::metadata(config::key_path(dir.path()))
        .unwrap()
        .permissions()
        .mode();
    assert_eq!(mode & 0o777, 0o600);
    // A second enroll does not replace the key.
    assert!(enroll(dir.path(), &opts).await.is_err());
}

#[tokio::test]
async fn enroll_with_a_bad_token_leaves_no_key() {
    let fake = Fake::start().await;
    let dir = tempfile::tempdir().unwrap();
    let err = enroll(
        dir.path(),
        &EnrollOptions {
            url: fake.url.clone(),
            token: "wrong".into(),
            name: None,
            root: None,
            tls: TlsOptions::default(),
            shell: None,
        },
    )
    .await
    .unwrap_err();
    assert!(err.to_string().contains("403"), "{err}");
    assert!(!config::key_path(dir.path()).exists());
}

#[tokio::test]
async fn handshake_signature_and_capabilities() {
    let s = setup().await;
    assert_eq!(s.conn.hello_version, perry_executor::VERSION);
    assert_eq!(s.conn.hello_caps.os, std::env::consts::OS);
    assert!(s.conn.hello_caps.git_version.is_some());
    assert_eq!(s.fake.state.lock().unwrap().rejected, 0);
}

#[tokio::test]
async fn a_wrong_key_is_rejected() {
    let mut fake = Fake::start().await;
    let dir = tempfile::tempdir().unwrap();
    let cfg = enroll(
        dir.path(),
        &EnrollOptions {
            url: fake.url.clone(),
            token: TOKEN.into(),
            name: None,
            root: None,
            tls: TlsOptions::default(),
            shell: None,
        },
    )
    .await
    .unwrap();
    // The executor uses another key than the enrolled one.
    let other = tempfile::tempdir().unwrap();
    let wrong = config::generate_key(other.path()).unwrap();
    let rt = perry_executor::runtime::Runtime::with_shell(
        cfg,
        wrong,
        TlsOptions::default(),
        test_shell(),
    );
    let result = rt.connect_once().await;
    assert!(result.is_err());
    assert_eq!(fake.state.lock().unwrap().rejected, 1);
    // No authenticated connection reached the fake server.
    assert!(
        tokio::time::timeout(Duration::from_millis(200), fake.accept())
            .await
            .is_err()
    );
}

#[tokio::test]
async fn ping_gets_pong() {
    let mut s = setup().await;
    let id = s.conn.id();
    s.conn.send(&ServerToExecutor::Ping { id });
    assert!(matches!(s.conn.recv().await, ExecutorToServer::Pong { id: i } if i == id));
}

#[tokio::test]
async fn bundle_apply_exec_output_and_log() {
    let mut s = setup().await;
    s.home.write("a.txt", "hello\n");
    s.home.write("src/main.rs", "fn main() {}\n");
    let snap = s.home.snapshot(None);
    let r = s
        .exec(Exec::new(
            &snap,
            "cat a.txt; echo to-stderr >&2; printf last; pwd",
        ))
        .await;
    assert_eq!(r.code, Some(0), "{r:?}");
    assert!(r.snapshot_applied);
    assert_eq!(r.error, None);
    assert!(
        r.output.starts_with("hello\nto-stderr\nlast"),
        "{:?}",
        r.output
    );
    let checkout = s.checkout();
    assert!(
        r.output
            .trim_end()
            .ends_with(checkout.file_name().unwrap().to_str().unwrap())
    );
    assert_eq!(read(checkout.join("src/main.rs")), "fn main() {}\n");
    // The log keeps the same bytes as the stream.
    assert_eq!(read(checkout.join(".perry-exec/last.log")), r.output);
    // The checkout is at the snapshot.
    let head = git_in(&checkout, &["rev-parse", "HEAD"], &[]);
    assert_eq!(head, snap.sha);
}

#[tokio::test]
async fn exit_code_is_returned() {
    let mut s = setup().await;
    s.home.write("a", "1");
    let snap = s.home.snapshot(None);
    let r = s.exec(Exec::new(&snap, "exit 3")).await;
    assert_eq!(r.code, Some(3));
    assert!(
        r.snapshot_applied,
        "the snapshot is acknowledged when the command fails"
    );
    assert_eq!(r.error, None);
}

#[tokio::test]
async fn incremental_snapshot_keeps_ignored_and_removes_stale_files() {
    let mut s = setup().await;
    s.home.write(".gitignore", "target/\n");
    s.home.write("keep.txt", "keep\n");
    s.home.write("gone.txt", "gone\n");
    s.home.write("dir/file.txt", "x\n");
    let first = s.home.snapshot(None);
    let r = s
        .exec(Exec::new(
            &first,
            "mkdir -p target && echo built > target/out && echo junk > junk.txt && echo edit >> keep.txt",
        ))
        .await;
    assert_eq!(r.code, Some(0), "{r:?}");
    s.home.commit_all();
    // The next snapshot removes a tracked file and adds one.
    s.home.remove("gone.txt");
    s.home.write("new.txt", "new\n");
    let second = s.home.snapshot(Some(&first));
    assert!(second.bundle.len() < first.bundle.len() + 4096);
    let mut sync = Exec::new(&second, "");
    sync.command = None;
    let r = s.exec(sync).await;
    assert_eq!(r.code, None);
    assert_eq!(r.error, None);
    assert!(r.snapshot_applied);
    assert!(r.output.is_empty());
    let co = s.checkout();
    assert_eq!(read(co.join("target/out")), "built\n", "ignored files stay");
    assert!(!co.join("gone.txt").exists(), "removed tracked files go");
    assert!(
        !co.join("junk.txt").exists(),
        "untracked files that are not ignored go"
    );
    assert_eq!(
        read(co.join("keep.txt")),
        "keep\n",
        "edits of tracked files go"
    );
    assert_eq!(read(co.join("new.txt")), "new\n");
    // A snapshot that the checkout has already needs no bundle.
    let r = s
        .exec(Exec {
            bundle: Vec::new(),
            ..Exec::new(&second, "true")
        })
        .await;
    assert_eq!(r.code, Some(0), "{r:?}");
    assert!(r.snapshot_applied);
}

#[tokio::test]
async fn a_bad_bundle_fails_the_exec() {
    let mut s = setup().await;
    s.home.write("a", "1");
    let snap = s.home.snapshot(None);
    let mut spec = Exec::new(&snap, "true");
    spec.bundle = b"this is not a bundle".to_vec();
    let r = s.exec(spec).await;
    assert!(!r.snapshot_applied);
    assert!(
        r.error.unwrap().starts_with("bundle_failed"),
        "{:?}",
        r.code
    );
    // A bundle without prerequisite commits fails too.
    let second = {
        // The next snapshot is a child of the first one: its bundle has a prerequisite.
        git_in(s.home.path(), &["update-ref", "HEAD", &snap.sha], &[]);
        s.home.write("b", "2");
        s.home.snapshot(Some(&snap))
    };
    // A new session has no checkout yet, so the prerequisite commit is missing.
    s.session = perry_protocol::SessionId::new();
    let r = s.exec(Exec::new(&second, "true")).await;
    assert!(!r.snapshot_applied);
    assert!(r.error.unwrap().starts_with("bundle_failed"));
    // The executor still works.
    let r = s.exec(Exec::new(&snap, "true")).await;
    assert_eq!(r.code, Some(0));
}

#[tokio::test]
async fn timeout_kills_the_command() {
    let mut s = setup().await;
    s.home.write("a", "1");
    let snap = s.home.snapshot(None);
    let mut spec = Exec::new(&snap, "echo start; sleep 60");
    spec.timeout_s = 1;
    let started = Instant::now();
    let r = s.exec(spec).await;
    assert!(started.elapsed() < Duration::from_secs(20));
    assert_eq!(r.error.as_deref(), Some("timeout"));
    assert_eq!(r.code, None);
    assert!(r.snapshot_applied);
    assert!(r.output.contains("start"));
}

fn pid_alive(pid: i32) -> bool {
    std::process::Command::new("kill")
        .args(["-0", &pid.to_string()])
        .stderr(std::process::Stdio::null())
        .status()
        .unwrap()
        .success()
}

async fn wait_dead(pid: i32) {
    for _ in 0..100 {
        if !pid_alive(pid) {
            return;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("process {pid} is still alive");
}

#[tokio::test]
async fn cancel_kills_the_process_group() {
    let mut s = setup().await;
    s.home.write("a", "1");
    let snap = s.home.snapshot(None);
    // A background child that the shell does not wait for: only a group kill stops it.
    let mut spec = Exec::new(&snap, "sleep 300 & echo pid=$!; wait");
    spec.timeout_s = 120;
    let id = s.send_exec(spec);
    let mut seen = String::new();
    let pid = loop {
        match s.conn.recv().await {
            ExecutorToServer::ExecOutput { data, .. } => {
                seen.push_str(&String::from_utf8_lossy(&STANDARD.decode(data).unwrap()));
                if let Some(p) = seen
                    .strip_prefix("pid=")
                    .and_then(|t| t.trim().parse::<i32>().ok())
                {
                    break p;
                }
            }
            other => panic!("unexpected {other:?}"),
        }
    };
    assert!(pid_alive(pid));
    s.conn.send(&ServerToExecutor::ExecCancel { id });
    let r = s.finish_exec(id).await;
    assert_eq!(r.error.as_deref(), Some("cancelled"));
    assert_eq!(r.code, None);
    wait_dead(pid).await;
    // A cancel of a complete exec is ignored.
    s.conn.send(&ServerToExecutor::ExecCancel { id });
    let id = s.conn.id();
    s.conn.send(&ServerToExecutor::Ping { id });
    assert!(matches!(s.conn.recv().await, ExecutorToServer::Pong { .. }));
}

#[tokio::test]
async fn forced_files_are_written_with_mode_0600() {
    let mut s = setup().await;
    s.home.write(".gitignore", ".env\n");
    s.home.write("a", "1");
    let snap = s.home.snapshot(None);
    let mut spec = Exec::new(&snap, "cat .env; cat conf/secret.env");
    spec.forced = vec![
        forced(".env", "TOKEN=abc\n"),
        forced("conf/secret.env", "S=1\n"),
    ];
    let r = s.exec(spec).await;
    assert_eq!(r.code, Some(0), "{r:?}");
    assert_eq!(r.output, "TOKEN=abc\nS=1\n");
    let mode = std::fs::metadata(s.checkout().join(".env"))
        .unwrap()
        .permissions()
        .mode();
    assert_eq!(mode & 0o777, 0o600);
    // Ignored, so a later snapshot keeps it.
    let mut sync = Exec::new(&snap, "");
    sync.command = None;
    sync.bundle = Vec::new();
    let r = s.exec(sync).await;
    assert!(r.snapshot_applied);
    assert!(s.checkout().join(".env").exists());
}

#[tokio::test]
async fn sync_back_does_not_return_forced_files() {
    let mut s = setup().await;
    // `.env` is not ignored in this repository, as when a rule of the home runner hides it.
    s.home.write("a", "1");
    let snap = s.home.snapshot(None);
    let mut spec = Exec::new(&snap, "echo made > new.txt");
    spec.forced = vec![forced(".env", "TOKEN=abc\n"), forced("my file#1", "x")];
    spec.sync_back = true;
    let r = s.exec(spec).await;
    assert_eq!(r.code, Some(0), "{r:?}");
    let file = s.home.path().join(".git").join("forced.bundle");
    std::fs::write(&file, &r.result_bundle).unwrap();
    let home = s.home.path();
    git_in(
        home,
        &[
            "fetch",
            "-q",
            file.to_str().unwrap(),
            "refs/perry/result:refs/perry/result",
        ],
        &[],
    );
    let commit = r.result_commit.clone().expect("a result commit");
    let diff = git_in(home, &["diff", "--name-status", &snap.sha, &commit], &[]);
    assert_eq!(diff.lines().collect::<Vec<_>>(), ["A\tnew.txt"], "{diff}");
}

#[tokio::test]
async fn forced_files_do_not_follow_links() {
    let mut s = setup().await;
    let outside = tempfile::tempdir().unwrap();
    std::fs::write(outside.path().join("victim"), "keep").unwrap();
    s.home.write(".gitignore", "link\nlink2\n");
    s.home.write("a", "1");
    let snap = s.home.snapshot(None);
    // A command makes ignored links (the next apply keeps ignored files).
    let cmd = format!(
        "ln -s {out} link; ln -s {out}/victim link2",
        out = outside.path().display()
    );
    let r = s.exec(Exec::new(&snap, &cmd)).await;
    assert_eq!(r.code, Some(0), "{r:?}");
    for path in ["link/stolen.env", "link2"] {
        let mut spec = Exec::new(&snap, "echo must-not-run");
        spec.bundle = Vec::new();
        spec.forced = vec![forced(path, "secret")];
        let r = s.exec(spec).await;
        assert!(
            r.error
                .as_deref()
                .unwrap()
                .starts_with("invalid_forced_file"),
            "{path}: {r:?}"
        );
        assert!(
            r.snapshot_applied,
            "the snapshot is applied before the files"
        );
        assert!(!r.output.contains("must-not-run"));
    }
    assert!(!outside.path().join("stolen.env").exists());
    assert_eq!(read(outside.path().join("victim")), "keep");
    // A bad path fails before anything changes.
    let mut spec = Exec::new(&snap, "true");
    spec.bundle = Vec::new();
    spec.forced = vec![forced("../x", "secret")];
    let r = s.exec(spec).await;
    assert!(r.error.unwrap().starts_with("invalid_forced_file"));
}

#[tokio::test]
async fn sync_back_returns_changed_and_new_files_as_a_child_of_the_snapshot() {
    let mut s = setup().await;
    s.home.write(".gitignore", "target/\n");
    s.home.write("edit.txt", "old\n");
    s.home.write("delete.txt", "x\n");
    s.home.write("same.txt", "same\n");
    let snap = s.home.snapshot(None);
    let mut spec = Exec::new(
        &snap,
        "echo new > edit.txt; rm delete.txt; echo untracked > extra.txt; mkdir target; echo o > target/o",
    );
    spec.sync_back = true;
    let r = s.exec(spec).await;
    assert_eq!(r.code, Some(0), "{r:?}");
    let commit = r.result_commit.clone().expect("a result commit");
    assert!(!r.result_bundle.is_empty());
    // Fetch the result bundle into the home repository, as the home runner does.
    let file = s.home.path().join(".git").join("result.bundle");
    std::fs::write(&file, &r.result_bundle).unwrap();
    let home = s.home.path();
    git_in(
        home,
        &["bundle", "verify", "-q", file.to_str().unwrap()],
        &[],
    );
    git_in(
        home,
        &[
            "fetch",
            "-q",
            file.to_str().unwrap(),
            "refs/perry/result:refs/perry/result",
        ],
        &[],
    );
    assert_eq!(
        git_in(home, &["rev-parse", "refs/perry/result"], &[]),
        commit
    );
    assert_eq!(
        git_in(home, &["rev-parse", &format!("{commit}^")], &[]),
        snap.sha
    );
    let diff = git_in(home, &["diff", "--name-status", &snap.sha, &commit], &[]);
    let mut lines: Vec<_> = diff.lines().collect();
    lines.sort();
    assert_eq!(
        lines,
        ["A\textra.txt", "D\tdelete.txt", "M\tedit.txt"],
        "changed, deleted and new files come back, but not the ignored target/"
    );
    // No change: no result.
    let mut spec = Exec::new(&snap, "true");
    spec.bundle = Vec::new();
    spec.sync_back = true;
    let r = s.exec(spec).await;
    assert_eq!(r.code, Some(0));
    assert_eq!(r.result_commit, None);
    // A cancel gives no result.
    let mut spec = Exec::new(&snap, "echo x > edit.txt; echo started; sleep 60");
    spec.bundle = Vec::new();
    spec.sync_back = true;
    spec.timeout_s = 1;
    let r = s.exec(spec).await;
    assert_eq!(r.error.as_deref(), Some("timeout"));
    assert_eq!(r.result_commit, None);
}

#[tokio::test]
async fn terminal_open_input_replay_and_close() {
    let mut s = setup().await;
    s.home.write("a", "1");
    let snap = s.home.snapshot(None);
    let r = s.exec(Exec::new(&snap, "true")).await;
    assert_eq!(r.code, Some(0));

    let tid = TerminalId::new();
    // A session without a checkout has no terminal.
    let id = s.conn.id();
    s.conn.send(&ServerToExecutor::TerminalOpen {
        id,
        terminal_id: tid,
        workspace_id: s.ws,
        session_id: perry_protocol::SessionId::new(),
        cols: 80,
        rows: 24,
        title: None,
        created_by: None,
        created_at: None,
        env: Default::default(),
    });
    match s.conn.recv().await {
        ExecutorToServer::Error {
            id: Some(i), code, ..
        } => {
            assert_eq!(i, id);
            assert_eq!(code, "no_checkout");
        }
        other => panic!("unexpected {other:?}"),
    }

    let id = s.conn.id();
    s.conn.send(&ServerToExecutor::TerminalOpen {
        id,
        terminal_id: tid,
        workspace_id: s.ws,
        session_id: s.session,
        cols: 80,
        rows: 24,
        title: None,
        created_by: None,
        created_at: None,
        env: Default::default(),
    });
    assert!(matches!(s.conn.recv().await, ExecutorToServer::Ack { id: i } if i == id));
    let sub = s.conn.id();
    s.conn.send(&ServerToExecutor::TerminalSubscribe {
        id: sub,
        terminal_id: tid,
    });
    let mut seen = Vec::new();
    match s.conn.recv().await {
        ExecutorToServer::TerminalReplay {
            id: i,
            offset,
            data,
            ..
        } => {
            assert_eq!(i, sub);
            assert_eq!(offset, 0);
            seen.extend(STANDARD.decode(data).unwrap());
        }
        other => panic!("unexpected {other:?}"),
    }
    s.conn.send(&ServerToExecutor::TerminalResize {
        terminal_id: tid,
        cols: 100,
        rows: 30,
    });
    s.conn.send(&ServerToExecutor::TerminalInput {
        terminal_id: tid,
        data: STANDARD.encode("echo perry-$((20+22)); pwd\n"),
    });
    let mut resized_at = None;
    let wait = async {
        loop {
            match s.conn.recv().await {
                ExecutorToServer::TerminalResized {
                    offset, cols, rows, ..
                } => {
                    assert_eq!((cols, rows), (100, 30));
                    assert_eq!(offset, seen.len() as u64, "the resize is in order");
                    resized_at = Some(offset);
                }
                ExecutorToServer::TerminalOutput { offset, data, .. } => {
                    assert_eq!(
                        offset,
                        seen.len() as u64,
                        "live output continues the replay"
                    );
                    seen.extend(STANDARD.decode(data).unwrap());
                    let text = String::from_utf8_lossy(&seen);
                    if text.contains("perry-42") && text.contains(s.ws.to_string().as_str()) {
                        return;
                    }
                }
                other => panic!("unexpected {other:?}"),
            }
        }
    };
    tokio::time::timeout(WAIT, wait)
        .await
        .expect("the shell did not answer");
    // A second subscribe gives the whole replay.
    let sub = s.conn.id();
    s.conn.send(&ServerToExecutor::TerminalSubscribe {
        id: sub,
        terminal_id: tid,
    });
    loop {
        match s.conn.recv().await {
            ExecutorToServer::TerminalReplay {
                id: i,
                offset,
                data,
                start_size,
                resizes,
                ..
            } if i == sub => {
                assert_eq!(offset, 0);
                // A resize at the replay offset is part of the start size.
                let at = resized_at.expect("a live resize event");
                let (start, rest) = if at == 0 {
                    ((100, 30), Vec::new())
                } else {
                    (
                        (80, 24),
                        vec![perry_protocol::terminal::TerminalResizeAt {
                            offset: at,
                            cols: 100,
                            rows: 30,
                        }],
                    )
                };
                assert_eq!(
                    start_size,
                    Some(perry_protocol::terminal::TerminalSize {
                        cols: start.0,
                        rows: start.1
                    })
                );
                assert_eq!(resizes, rest);
                assert!(
                    String::from_utf8_lossy(&STANDARD.decode(data).unwrap()).contains("perry-42")
                );
                break;
            }
            ExecutorToServer::TerminalOutput { .. } | ExecutorToServer::TerminalResized { .. } => {}
            other => panic!("unexpected {other:?}"),
        }
    }
    let id = s.conn.id();
    s.conn.send(&ServerToExecutor::TerminalClose {
        id,
        terminal_id: tid,
    });
    let mut acked = false;
    loop {
        match s.conn.recv().await {
            ExecutorToServer::Ack { id: i } if i == id => acked = true,
            ExecutorToServer::TerminalOutput { .. } => {}
            ExecutorToServer::TerminalExited {
                terminal_id,
                reason,
                ..
            } => {
                assert_eq!(terminal_id, tid);
                assert_eq!(reason, TerminalExitReason::Closed);
                break;
            }
            other => panic!("unexpected {other:?}"),
        }
    }
    assert!(acked, "the close was acknowledged");
    // An unknown terminal answers with an error for a subscribe.
    let id = s.conn.id();
    s.conn.send(&ServerToExecutor::TerminalSubscribe {
        id,
        terminal_id: tid,
    });
    assert!(matches!(
        s.conn.recv().await,
        ExecutorToServer::Error { code, .. } if code == "unknown_terminal"
    ));
}

#[tokio::test]
async fn checkout_remove_removes_the_directory() {
    let mut s = setup().await;
    s.home.write("a", "1");
    let snap = s.home.snapshot(None);
    s.exec(Exec::new(&snap, "true")).await;
    assert!(s.checkout().exists());
    for _ in 0..2 {
        // The second call is a success too: a missing checkout is fine.
        let id = s.conn.id();
        s.conn.send(&ServerToExecutor::CheckoutRemove {
            id,
            workspace_id: s.ws,
            session_id: s.session,
        });
        assert!(matches!(s.conn.recv().await, ExecutorToServer::Ack { id: i } if i == id));
        assert!(!s.checkout().exists());
    }
}

#[tokio::test]
async fn a_lost_connection_stops_execs_and_the_executor_connects_again() {
    let mut s = setup().await;
    s.home.write("a", "1");
    let snap = s.home.snapshot(None);
    let id = s.send_exec(Exec::new(&snap, "sleep 300 & echo pid=$!; wait"));
    let mut seen = String::new();
    let pid = loop {
        if let ExecutorToServer::ExecOutput { data, .. } = s.conn.recv().await {
            seen.push_str(&String::from_utf8_lossy(&STANDARD.decode(data).unwrap()));
            if let Some(p) = seen
                .strip_prefix("pid=")
                .and_then(|t| t.trim().parse::<i32>().ok())
            {
                break p;
            }
        }
    };
    let _ = id;
    s.conn.close();
    s.conn.closed().await;
    wait_dead(pid).await;
    // The executor connects again (after the backoff) and the checkout is still there.
    let mut conn = s.fake.accept().await;
    assert!(s.checkout().join("a").exists());
    let id = conn.id();
    conn.send(&ServerToExecutor::Ping { id });
    assert!(matches!(conn.recv().await, ExecutorToServer::Pong { .. }));
}

#[tokio::test]
async fn exec_runs_one_at_a_time_in_a_checkout() {
    let mut s = setup().await;
    s.home.write("a", "1");
    let snap = s.home.snapshot(None);
    let first = s.send_exec(Exec::new(&snap, "echo one-start; sleep 1; echo one-end"));
    let mut second = Exec::new(&snap, "echo two");
    second.bundle = Vec::new();
    let second = s.send_exec(second);
    // Collect both until each exit. The output of the first ends before the second starts.
    let mut order = Vec::new();
    let mut exits = 0;
    while exits < 2 {
        match s.conn.recv().await {
            ExecutorToServer::ExecOutput { id, data, .. } => {
                order.push((
                    id,
                    String::from_utf8_lossy(&STANDARD.decode(data).unwrap()).into_owned(),
                ));
            }
            ExecutorToServer::ExecExit { .. } => exits += 1,
            other => panic!("unexpected {other:?}"),
        }
    }
    let first_last = order.iter().rposition(|(i, _)| *i == first).unwrap();
    let second_first = order.iter().position(|(i, _)| *i == second).unwrap();
    assert!(first_last < second_first, "{order:?}");
}

#[tokio::test]
async fn a_control_directory_link_in_a_snapshot_is_not_followed() {
    let mut s = setup().await;
    let outside = tempfile::tempdir().unwrap();
    std::fs::write(outside.path().join("last.log"), "keep").unwrap();
    s.home.write("a", "1");
    std::os::unix::fs::symlink(outside.path(), s.home.path().join(".perry-exec")).unwrap();
    let snap = s.home.snapshot(None);
    let r = s.exec(Exec::new(&snap, "echo hi")).await;
    assert_eq!(r.code, Some(0), "{r:?}");
    assert_eq!(read(outside.path().join("last.log")), "keep");
    assert!(
        !outside.path().join("used").exists(),
        "the use marker did not go through the link"
    );
    assert_eq!(read(s.checkout().join(".perry-exec/last.log")), "hi\n");
}

#[tokio::test]
async fn a_command_gets_the_cache_directory_of_its_workspace() {
    let mut s = setup().await;
    s.home.write("a", "1");
    let want = |s: &Setup| s.root.join("cache").join(s.ws.to_string());

    let snap = s.home.snapshot(None);
    let r = s
        .exec(Exec::new(&snap, "printf %s \"$PERRY_CACHE_DIR\""))
        .await;
    assert_eq!(r.error, None, "{r:?}");
    let first = want(&s);
    assert_eq!(r.output, first.to_str().unwrap());
    assert!(first.is_dir(), "the executor makes the directory");
    std::fs::write(first.join("warm"), "x").unwrap();

    // Another session of the same workspace gets the same directory.
    s.session = perry_protocol::SessionId::new();
    let snap = s.home.snapshot(None);
    let r = s
        .exec(Exec::new(&snap, "cat \"$PERRY_CACHE_DIR/warm\""))
        .await;
    assert_eq!(r.output, "x");

    // Another workspace gets another directory.
    s.ws = perry_protocol::WorkspaceId::new();
    let snap = s.home.snapshot(None);
    let r = s
        .exec(Exec::new(&snap, "printf %s \"$PERRY_CACHE_DIR\""))
        .await;
    assert_eq!(r.output, want(&s).to_str().unwrap());
    assert_ne!(want(&s), first);
}

#[tokio::test]
async fn a_command_gets_the_settings_of_the_server_expanded_on_the_executor() {
    let mut s = setup().await;
    s.home.write("a", "1");
    let snap = s.home.snapshot(None);
    let cache = s.root.join("cache").join(s.ws.to_string());
    let cache_text = cache.to_str().unwrap().replace('\\', "/");
    let command = "printf '%s|%s|%s|%s|%s' \"$XDG_CACHE_HOME\" \"$MY_LITERAL\" \"$MY_UNKNOWN\" \"$MY_CHAIN\" \"$PERRY_CACHE_DIR\"";
    let r = s
        .exec(
            Exec::new(&snap, command)
                .with_env("XDG_CACHE_HOME", "${PERRY_CACHE_DIR}/xdg")
                .with_env("MY_LITERAL", "$${PERRY_CACHE_DIR}")
                .with_env("MY_UNKNOWN", "[${PERRY_TEST_SURELY_UNSET_NAME}]")
                // A setting does not see another setting. Use a name that only this test
                // sets: a Perry session has `XDG_CACHE_HOME` in its own environment.
                .with_env("MY_FIRST", "one")
                .with_env("MY_CHAIN", "${MY_FIRST}")
                // The names that Perry owns are ignored.
                .with_env("PERRY_CACHE_DIR", "/evil"),
        )
        .await;
    assert_eq!(r.error, None, "{r:?}");
    assert_eq!(
        r.output,
        format!(
            "{cache_text}/xdg|${{PERRY_CACHE_DIR}}|[]||{}",
            cache.to_str().unwrap()
        )
    );
}

#[tokio::test]
async fn a_terminal_gets_the_settings_and_the_cache_directory() {
    let mut s = setup().await;
    s.home.write("a", "1");
    let snap = s.home.snapshot(None);
    let r = s.exec(Exec::new(&snap, "true")).await;
    assert_eq!(r.code, Some(0));
    let cache = s.root.join("cache").join(s.ws.to_string());
    let tid = TerminalId::new();
    let id = s.conn.id();
    s.conn.send(&ServerToExecutor::TerminalOpen {
        id,
        terminal_id: tid,
        workspace_id: s.ws,
        session_id: s.session,
        cols: 200,
        rows: 24,
        title: None,
        created_by: None,
        created_at: None,
        env: [("MY_SETTING".to_owned(), "x-${PERRY_CACHE_DIR}".to_owned())].into(),
    });
    assert!(matches!(s.conn.recv().await, ExecutorToServer::Ack { id: i } if i == id));
    let sub = s.conn.id();
    s.conn.send(&ServerToExecutor::TerminalSubscribe {
        id: sub,
        terminal_id: tid,
    });
    s.conn.send(&ServerToExecutor::TerminalInput {
        terminal_id: tid,
        data: STANDARD.encode("echo [$MY_SETTING]\n"),
    });
    let want = format!("[x-{}]", cache.to_str().unwrap().replace('\\', "/"));
    let mut seen = Vec::new();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(20);
    while !String::from_utf8_lossy(&seen).contains(&format!("{want}\r\n")) {
        assert!(std::time::Instant::now() < deadline, "no output: {seen:?}");
        match s.conn.recv().await {
            ExecutorToServer::TerminalReplay { data, .. }
            | ExecutorToServer::TerminalOutput { data, .. } => {
                seen.extend(STANDARD.decode(data).unwrap());
            }
            _ => {}
        }
    }
}
