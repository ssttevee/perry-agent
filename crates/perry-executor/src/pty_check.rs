//! `perry-executor pty-check`: start the terminal shell without a server and show what it
//! writes. It uses the same code as `Terminals::open` (`spawn_pty` and `read_output`).

use std::io::Write;
use std::path::Path;
use std::sync::mpsc;
use std::time::{Duration, Instant};

use crate::exec::ShellSpec;
use crate::terminal::{read_output, spawn_pty};

/// The text that the check sends to the shell, after [`SEND_AFTER`].
const PROBE: &str = "echo perry-pty-ok\r";
const MARKER: &str = "perry-pty-ok";
const SEND_AFTER: Duration = Duration::from_secs(1);

/// What the check saw.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Report {
    pub bytes: usize,
    pub marker_seen: bool,
    /// `None` when the shell still runs at the end (the check kills it).
    pub exit_code: Option<u32>,
}

impl Report {
    pub fn summary(&self) -> String {
        let exit = match self.exit_code {
            Some(code) => format!("exited with code {code}"),
            None => "still running (killed by the check)".to_owned(),
        };
        format!(
            "result: {} byte(s) read, {} found: {}, shell {exit}",
            self.bytes,
            MARKER,
            if self.marker_seen { "yes" } else { "no" },
        )
    }
}

/// Show a chunk with escapes, so that control bytes are visible.
pub fn escape(bytes: &[u8]) -> String {
    bytes
        .iter()
        .flat_map(|b| std::ascii::escape_default(*b))
        .map(char::from)
        .collect()
}

/// `true` when a line of the output is the marker alone. The echo of the typed command is on a
/// line with the prompt and the word `echo`, so it does not count. An escape sequence counts as
/// a line break, because ConPTY often moves the cursor (`ESC [ 7 ; 1 H`) in place of `\r\n`.
pub fn marker_on_own_line(output: &[u8]) -> bool {
    let text = String::from_utf8_lossy(output);
    let mut plain = String::new();
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\x1b' {
            // Skip a CSI sequence (`ESC [ ... final`) or a two-character escape.
            plain.push('\n');
            if chars.peek() == Some(&'[') {
                chars.next();
                for n in chars.by_ref() {
                    if ('\x40'..='\x7e').contains(&n) {
                        break;
                    }
                }
            } else {
                chars.next();
            }
        } else {
            plain.push(c);
        }
    }
    plain.split(['\n', '\r']).any(|line| line.trim() == MARKER)
}

/// Run the check for `seconds`. It prints each chunk to stdout and returns the report.
pub fn run(shell: &ShellSpec, cwd: &Path, seconds: u64) -> anyhow::Result<Report> {
    let (program, args) = shell.terminal_command();
    println!("pty-check: {program} {args:?} in {}", cwd.display());
    let spawned = spawn_pty(shell, cwd, 80, 24, &crate::exec::ChildEnv::default())
        .map_err(|e| anyhow::anyhow!("{e}"))?;
    let mut child = spawned.child;
    let mut reader = spawned.reader;
    let mut writer = spawned.writer;
    let (chunks_tx, chunks_rx) = mpsc::channel::<Vec<u8>>();
    let (reply_tx, reply_rx) = mpsc::channel::<Vec<u8>>();
    std::thread::spawn(move || {
        read_output(
            &mut reader,
            |bytes| {
                let _ = chunks_tx.send(bytes.to_vec());
            },
            |reply| {
                let _ = reply_tx.send(reply.to_vec());
            },
        );
    });

    let start = Instant::now();
    let end = start + Duration::from_secs(seconds.max(2));
    let mut all = Vec::new();
    let mut sent = false;
    let mut exit_code = None;
    while Instant::now() < end {
        while let Ok(reply) = reply_rx.try_recv() {
            println!(
                "[{:>5} ms] answered a cursor query",
                start.elapsed().as_millis()
            );
            let _ = writer.write_all(&reply).and_then(|()| writer.flush());
        }
        if !sent && start.elapsed() >= SEND_AFTER {
            sent = true;
            println!(
                "[{:>5} ms] write {}",
                start.elapsed().as_millis(),
                escape(PROBE.as_bytes())
            );
            if let Err(e) = writer
                .write_all(PROBE.as_bytes())
                .and_then(|()| writer.flush())
            {
                println!("write failed: {e}");
            }
        }
        match chunks_rx.recv_timeout(Duration::from_millis(50)) {
            Ok(chunk) => {
                println!(
                    "[{:>5} ms] read {} byte(s): {}",
                    start.elapsed().as_millis(),
                    chunk.len(),
                    escape(&chunk)
                );
                all.extend_from_slice(&chunk);
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {}
            Err(mpsc::RecvTimeoutError::Disconnected) => break,
        }
        if let Ok(Some(status)) = child.try_wait() {
            exit_code = Some(status.exit_code());
            break;
        }
    }
    if exit_code.is_none() {
        let _ = child.kill();
        let _ = child.wait();
    }
    // Take the last chunks that the reader still has.
    while let Ok(chunk) = chunks_rx.recv_timeout(Duration::from_millis(200)) {
        println!("[  end  ] read {} byte(s): {}", chunk.len(), escape(&chunk));
        all.extend_from_slice(&chunk);
    }
    let report = Report {
        bytes: all.len(),
        marker_seen: marker_on_own_line(&all),
        exit_code,
    };
    println!("{}", report.summary());
    Ok(report)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn escape_shows_control_bytes() {
        assert_eq!(escape(b"a\x1b[6n\r\n"), "a\\x1b[6n\\r\\n");
    }

    #[test]
    fn the_marker_must_be_alone_on_a_line() {
        assert!(!marker_on_own_line(b"C:\\x>echo perry-pty-ok\r\n"));
        assert!(marker_on_own_line(
            b"echo perry-pty-ok\r\n\x1b[0mperry-pty-ok\r\n"
        ));
        // ConPTY on Windows: a cursor move in place of the line break after the marker.
        assert!(marker_on_own_line(
            b"echo perry-pty-ok\r\n\x1b[?25lperry-pty-ok\x1b[7;1HE:\\x>\x1b[?25h"
        ));
    }

    #[cfg(unix)]
    #[test]
    fn the_check_sees_the_answer_of_a_shell() {
        let dir = tempfile::tempdir().unwrap();
        let shell = ShellSpec {
            program: "/bin/sh".into(),
            args: vec!["-c".into()],
            env: Default::default(),
        };
        let report = run(&shell, dir.path(), 4).unwrap();
        assert!(report.marker_seen, "{}", report.summary());
    }
}
