//! Tests of `perry-executor upgrade`: the swap in a running executor, the check of the new
//! program, and the download of a release from a local HTTP server.
#![cfg(unix)]

mod common;

use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use common::*;
use perry_executor::release;
use perry_executor::upgrade::{self, Outcome, Source};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

const EXE: &str = env!("CARGO_BIN_EXE_perry-executor");

fn script(dir: &Path, name: &str, body: &str) -> PathBuf {
    let path = dir.join(name);
    std::fs::write(&path, format!("#!/bin/sh\n{body}\n")).unwrap();
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
    path
}

/// A program that says it is a perry-executor, and that writes its arguments to `marker`
/// when it runs as the executor.
fn marker_program(dir: &Path, name: &str, marker: &Path) -> PathBuf {
    script(
        dir,
        name,
        &format!(
            "case \"$1\" in --version) echo perry-executor 9.9.9; exit 0;; esac\n\
             echo \"started $@\" > '{}'\nexec sleep 60",
            marker.display()
        ),
    )
}

async fn wait_for(path: &Path, what: &str) -> String {
    // The first start of a new script can take more than 10 seconds on a loaded Mac.
    let end = Instant::now() + Duration::from_secs(120);
    loop {
        if let Ok(text) = std::fs::read_to_string(path) {
            return text;
        }
        assert!(Instant::now() < end, "timeout while waiting for {what}");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

fn upgrade_command(s: &Setup, exe: &Path, args: &[&str]) -> std::process::Output {
    Command::new(exe)
        .arg("upgrade")
        .args(args)
        .env("PERRY_EXECUTOR_HOME", s.config_dir.path())
        .stdin(Stdio::null())
        .output()
        .unwrap()
}

/// Copy the real program to a directory, as an installed program.
fn install_copy(dir: &Path) -> PathBuf {
    let bin = dir.join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    let exe = bin.join("perry-executor");
    std::fs::copy(EXE, &exe).unwrap();
    exe
}

#[tokio::test]
async fn a_running_executor_waits_for_its_exec_and_then_becomes_the_new_program() {
    let tools = tempfile::tempdir().unwrap();
    let exe = install_copy(tools.path());
    let (mut s, mut child) = setup_process(&exe).await;
    let marker = tools.path().join("marker");
    let new = marker_program(tools.path(), "new", &marker);

    // A command runs for about two seconds.
    s.home.write("a", "1");
    let snap = s.home.snapshot(None);
    let id = s.send_exec(Exec::new(&snap, "sleep 2; echo done"));
    tokio::time::sleep(Duration::from_millis(500)).await;

    // The upgrade command returns at once, and it does not swap.
    let started = Instant::now();
    let out = upgrade_command(&s, &exe, &["--binary", new.to_str().unwrap()]);
    assert!(out.status.success(), "{out:?}");
    assert!(started.elapsed() < Duration::from_secs(5));
    assert!(
        String::from_utf8_lossy(&out.stdout).contains("9.9.9"),
        "{out:?}"
    );
    tokio::time::sleep(Duration::from_millis(700)).await;
    assert!(!marker.exists(), "the swap waits for the command");
    assert_eq!(child.try_wait().unwrap(), None);

    // A new exec during the wait is refused with a clear code. The messages of the first
    // command can come in between, so collect them.
    use perry_protocol::executor::ExecutorToServer as M;
    let id2 = s.send_exec(Exec::new(&snap, "echo late"));
    let mut refused = false;
    let mut output = Vec::new();
    let mut exit = None;
    while !(refused && exit.is_some()) {
        match s.conn.recv().await {
            M::Error {
                id: Some(i), code, ..
            } if i == id2 => {
                assert_eq!(code, "executor_upgrading");
                refused = true;
            }
            M::ExecOutput { id: i, data, .. } if i == id => {
                output.extend(
                    base64::Engine::decode(&base64::engine::general_purpose::STANDARD, data)
                        .unwrap(),
                );
            }
            M::ExecExit {
                id: i, code, error, ..
            } if i == id => exit = Some((code, error)),
            other => panic!("unexpected message: {other:?}"),
        }
    }
    // The first command ends well. Its result is complete.
    assert_eq!(exit, Some((Some(0), None)));
    assert!(
        String::from_utf8_lossy(&output).contains("done"),
        "{output:?}"
    );

    // Then the program becomes the new one, in the same process, with the same arguments.
    let text = wait_for(&marker, "the new program").await;
    assert_eq!(text.trim(), "started run");
    assert_eq!(child.try_wait().unwrap(), None, "the process id stays");
    assert_eq!(
        std::fs::read(&exe).unwrap(),
        std::fs::read(&new).unwrap(),
        "the installed program is the new one"
    );
    assert!(!upgrade::request_path(&s.root).exists());
    let _ = child.kill();
    let _ = child.wait();
}

#[tokio::test]
async fn a_bad_program_changes_nothing() {
    let tools = tempfile::tempdir().unwrap();
    let exe = install_copy(tools.path());
    let (s, mut child) = setup_process(&exe).await;
    let before = std::fs::read(&exe).unwrap();
    let bad = script(tools.path(), "bad", "echo perry-executor 1.0.0; exit 3");
    let out = upgrade_command(&s, &exe, &["--binary", bad.to_str().unwrap()]);
    assert!(!out.status.success(), "{out:?}");
    assert!(
        String::from_utf8_lossy(&out.stderr).contains("--version failed"),
        "{out:?}"
    );
    assert_eq!(std::fs::read(&exe).unwrap(), before);
    assert!(!upgrade::request_path(&s.root).exists());
    assert!(upgrade::staged_files(&exe).is_empty());
    // The executor still works.
    let mut s = s;
    s.home.write("a", "1");
    let snap = s.home.snapshot(None);
    let r = s.exec(Exec::new(&snap, "echo still-here")).await;
    assert_eq!(r.output.trim(), "still-here");
    let _ = child.kill();
    let _ = child.wait();
}

#[tokio::test]
async fn without_a_running_executor_the_swap_is_direct() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("root");
    let target = tmp.path().join("perry-executor");
    std::fs::write(&target, "old").unwrap();
    let new = script(tmp.path(), "new", "echo perry-executor 2.0.0");
    let out = upgrade::upgrade(&root, Some(&target), Source::Binary(new.clone()))
        .await
        .unwrap();
    assert_eq!(
        out,
        Outcome::Swapped {
            version: "2.0.0".into()
        }
    );
    assert_eq!(
        std::fs::read(&target).unwrap(),
        std::fs::read(&new).unwrap()
    );
    assert!(upgrade::staged_files(&target).is_empty());
    assert!(!upgrade::request_path(&root).exists());
}

#[test]
fn a_failed_exec_puts_the_old_program_back() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path().join("root");
    let target = script(tmp.path(), "perry-executor", "echo old");
    // The staged file cannot run (no execute bit), so `exec` fails after the rename.
    let staged = tmp.path().join("perry-executor.new-x");
    std::fs::write(&staged, "not a program").unwrap();
    let request = upgrade::Request {
        staged: staged.clone(),
        target: target.clone(),
        version: "2".into(),
    };
    let lock = perry_executor::prune::RunLock::acquire(&root).unwrap();
    let err = upgrade::apply(&root, &request, vec![], lock).unwrap_err();
    assert!(err.to_string().contains("old program is back"), "{err}");
    assert!(
        std::fs::read_to_string(&target)
            .unwrap()
            .contains("echo old")
    );
    assert!(!upgrade::old_path(&target).exists());
    assert!(!upgrade::request_path(&root).exists());
}

// -----------------------------------------------------------------------------------------
// Releases from a local HTTP server
// -----------------------------------------------------------------------------------------

/// Serve `files` (path to bytes) on a local port. Other paths get 404.
async fn serve(files: Vec<(String, Vec<u8>)>) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        loop {
            let Ok((mut stream, _)) = listener.accept().await else {
                return;
            };
            let files = files.clone();
            tokio::spawn(async move {
                let mut buf = vec![0u8; 4096];
                let n = stream.read(&mut buf).await.unwrap_or(0);
                let head = String::from_utf8_lossy(&buf[..n]).into_owned();
                let path = head
                    .lines()
                    .next()
                    .and_then(|l| l.split_whitespace().nth(1))
                    .unwrap_or("")
                    .to_owned();
                let (status, body) = match files.iter().find(|(p, _)| *p == path) {
                    Some((_, body)) => ("200 OK", body.clone()),
                    None => ("404 Not Found", b"no".to_vec()),
                };
                let head = format!(
                    "HTTP/1.1 {status}\r\ncontent-length: {}\r\nconnection: close\r\n\r\n",
                    body.len()
                );
                let _ = stream.write_all(head.as_bytes()).await;
                let _ = stream.write_all(&body).await;
                let _ = stream.shutdown().await;
            });
        }
    });
    format!("http://{addr}")
}

/// Make the archive of a release with `program` inside, like `scripts/release/executor.sh`.
fn make_archive(dir: &Path, version: &str, program: &Path) -> (String, Vec<u8>) {
    let target = release::current_target().unwrap();
    let name = format!("perry-executor-{version}-{target}");
    let stage = dir.join("stage");
    std::fs::create_dir_all(stage.join(&name)).unwrap();
    std::fs::copy(program, stage.join(&name).join("perry-executor")).unwrap();
    std::fs::write(stage.join(&name).join("LICENSE-MIT"), "x").unwrap();
    let archive = dir.join(release::archive_name(version, target));
    let status = Command::new("tar")
        .arg("-C")
        .arg(&stage)
        .arg("-czf")
        .arg(&archive)
        .arg(&name)
        .status()
        .unwrap();
    assert!(status.success());
    (
        release::archive_name(version, target),
        std::fs::read(archive).unwrap(),
    )
}

#[tokio::test]
async fn a_release_is_downloaded_checked_and_installed() {
    let tmp = tempfile::tempdir().unwrap();
    let new = script(tmp.path(), "new", "echo perry-executor 3.1.4");
    let (archive_name, archive) = make_archive(tmp.path(), "3.1.4", &new);
    let sums = format!(
        "{}  {archive_name}\n{}  other.tar.gz\n",
        release::sha256_hex(&archive),
        "0".repeat(64)
    );
    let base = serve(vec![
        ("/v3.1.4/SHA256SUMS".into(), sums.into_bytes()),
        (format!("/v3.1.4/{archive_name}"), archive),
    ])
    .await;

    let root = tmp.path().join("root");
    let target = tmp.path().join("perry-executor");
    std::fs::write(&target, "old").unwrap();
    let source = |version: &str| Source::Release {
        version: version.into(),
        base_url: base.clone(),
        target: release::current_target().unwrap().into(),
    };
    let out = upgrade::upgrade(&root, Some(&target), source("3.1.4"))
        .await
        .unwrap();
    assert_eq!(
        out,
        Outcome::Swapped {
            version: "3.1.4".into()
        }
    );
    assert_eq!(
        std::fs::read(&target).unwrap(),
        std::fs::read(&new).unwrap()
    );
    assert!(
        !root
            .join("tmp")
            .join(format!("upgrade-{}", std::process::id()))
            .exists(),
        "the download directory is removed"
    );

    // A version that is not on the server fails and changes nothing.
    std::fs::write(&target, "old").unwrap();
    let err = upgrade::upgrade(&root, Some(&target), source("9.9.9"))
        .await
        .unwrap_err();
    assert!(err.to_string().contains("404"), "{err}");
    assert_eq!(std::fs::read_to_string(&target).unwrap(), "old");
    // A bad version text does not reach the network.
    let err = upgrade::upgrade(&root, Some(&target), source("../x"))
        .await
        .unwrap_err();
    assert!(err.to_string().contains("not a version"), "{err}");
}

#[tokio::test]
async fn a_wrong_checksum_or_a_missing_entry_stops_the_upgrade() {
    let tmp = tempfile::tempdir().unwrap();
    let new = script(tmp.path(), "new", "echo perry-executor 1.2.3");
    let (archive_name, archive) = make_archive(tmp.path(), "1.2.3", &new);
    let wrong = format!("{}  {archive_name}\n", "ab".repeat(32));
    let other = format!("{}  something-else.tar.gz\n", release::sha256_hex(&archive));
    let base = serve(vec![
        ("/v1.2.3/SHA256SUMS".into(), wrong.into_bytes()),
        (format!("/v1.2.3/{archive_name}"), archive.clone()),
        ("/v1.2.4/SHA256SUMS".into(), other.into_bytes()),
        (
            format!("/v1.2.4/{}", archive_name.replace("1.2.3", "1.2.4")),
            archive,
        ),
    ])
    .await;
    let root = tmp.path().join("root");
    let target = tmp.path().join("perry-executor");
    std::fs::write(&target, "old").unwrap();
    for (version, want) in [("1.2.3", "does not match"), ("1.2.4", "no entry")] {
        let err = upgrade::upgrade(
            &root,
            Some(&target),
            Source::Release {
                version: version.into(),
                base_url: base.clone(),
                target: release::current_target().unwrap().into(),
            },
        )
        .await
        .unwrap_err();
        assert!(err.to_string().contains(want), "{version}: {err}");
        assert_eq!(std::fs::read_to_string(&target).unwrap(), "old");
        assert!(upgrade::staged_files(&target).is_empty());
    }
}
