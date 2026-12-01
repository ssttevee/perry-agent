//! Run one shell command in a checkout: login shell, one combined output stream with byte
//! offsets, a timeout, a cancel, and the exec log `.perry-exec/last.log`.

use std::collections::BTreeMap;
use std::io::{Read, Write};
use std::path::Path;
use std::process::Stdio;
use std::time::Duration;

use tokio::process::Command;
use tokio::sync::{mpsc, watch};

use crate::git::ensure_control_dir;

/// The file in the control directory with the output of the last exec.
pub const LAST_LOG: &str = "last.log";

/// How long we wait for the end of the output after the shell ended.
const DRAIN_GRACE: Duration = Duration::from_secs(1);

/// The program and the arguments before the command line.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShellSpec {
    pub program: String,
    /// The arguments that come before the command line (for example `-lc`).
    pub args: Vec<String>,
    /// The `[env]` table of `config.toml`. The values are not expanded yet: see
    /// [`ShellSpec::child_env`]. Never log the values, they can hold secrets.
    pub env: BTreeMap<String, String>,
}

/// The name of the variable that a value can use to add to the old value.
const PATH_VAR: &str = "PATH";

/// Replace the token `$PATH` (Unix) or `%PATH%` (Windows, any case) in `value` with
/// `inherited`. Other text stays as it is. `$PATH_X` is not a token.
pub fn expand_path_token(value: &str, inherited: &str) -> String {
    #[cfg(not(windows))]
    {
        let mut out = String::with_capacity(value.len());
        let mut rest = value;
        while let Some(at) = rest.find("$PATH") {
            let after = &rest[at + "$PATH".len()..];
            out.push_str(&rest[..at]);
            let continues = after
                .chars()
                .next()
                .is_some_and(|c| c.is_ascii_alphanumeric() || c == '_');
            if continues {
                out.push_str("$PATH");
            } else {
                out.push_str(inherited);
            }
            rest = after;
        }
        out.push_str(rest);
        out
    }
    #[cfg(windows)]
    {
        let token = "%PATH%";
        let lower = value.to_ascii_lowercase();
        let lower_token = token.to_ascii_lowercase();
        let mut out = String::with_capacity(value.len());
        let mut at = 0;
        while let Some(found) = lower[at..].find(&lower_token) {
            out.push_str(&value[at..at + found]);
            out.push_str(inherited);
            at += found + token.len();
        }
        out.push_str(&value[at..]);
        out
    }
}

/// Expand every value of `env` against `inherited_path` (an unset PATH is empty).
pub fn expand_env(
    env: &BTreeMap<String, String>,
    inherited_path: Option<&str>,
) -> Vec<(String, String)> {
    let inherited = inherited_path.unwrap_or("");
    env.iter()
        .map(|(k, v)| (k.clone(), expand_path_token(v, inherited)))
        .collect()
}

/// The PATH of this process. On Windows the name has any case.
fn inherited_path() -> Option<String> {
    std::env::vars_os()
        .find(|(k, _)| k.to_string_lossy().eq_ignore_ascii_case(PATH_VAR))
        .and_then(|(_, v)| v.into_string().ok())
}

impl ShellSpec {
    /// The variables from `[env]` with `$PATH` expanded against the PATH of this process.
    pub fn child_env(&self) -> Vec<(String, String)> {
        expand_env(&self.env, inherited_path().as_deref())
    }

    /// Like [`ShellSpec::from_config`], and with the `[env]` table of the config.
    pub fn from_full_config(config: Option<&crate::config::Config>) -> Self {
        let mut spec = Self::from_config(config.and_then(|c| c.shell.as_deref()));
        if let Some(config) = config {
            spec.env = config.env.clone();
        }
        spec
    }

    /// Unix: `$SHELL -lc`, else `/bin/bash` or `/bin/sh`. Windows: the configured shell (a
    /// program and its arguments, split at spaces), else `cmd /C`.
    pub fn from_config(configured: Option<&str>) -> Self {
        #[cfg(unix)]
        {
            let _ = configured;
            let program = std::env::var("SHELL")
                .ok()
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| {
                    if Path::new("/bin/bash").exists() {
                        "/bin/bash".into()
                    } else {
                        "/bin/sh".into()
                    }
                });
            Self {
                program,
                args: vec!["-lc".into()],
                env: BTreeMap::new(),
            }
        }
        #[cfg(not(unix))]
        {
            match parse_shell_command(configured.unwrap_or("")) {
                Some((program, args)) => Self {
                    program,
                    args,
                    env: BTreeMap::new(),
                },
                None => Self {
                    program: "cmd".into(),
                    args: vec!["/C".into()],
                    env: BTreeMap::new(),
                },
            }
        }
    }

    /// The program of a terminal. On Unix a login shell.
    pub fn terminal_command(&self) -> (String, Vec<String>) {
        #[cfg(unix)]
        {
            (self.program.clone(), vec!["-l".into()])
        }
        #[cfg(not(unix))]
        {
            (self.program.clone(), Vec::new())
        }
    }
}

/// Split a configured shell (`shell` in `config.toml`) into the program and its arguments.
/// The program can be in double quotes, so that it can have spaces:
/// `"C:\Program Files\Git\bin\bash.exe" -lc`. The arguments split at spaces.
/// It returns `None` for an empty value or a quote that does not end.
pub fn parse_shell_command(text: &str) -> Option<(String, Vec<String>)> {
    let text = text.trim();
    if text.is_empty() {
        return None;
    }
    let (program, rest) = if let Some(quoted) = text.strip_prefix('"') {
        let end = quoted.find('"')?;
        (&quoted[..end], &quoted[end + 1..])
    } else {
        match text.split_once(char::is_whitespace) {
            Some((program, rest)) => (program, rest),
            None => (text, ""),
        }
    };
    if program.is_empty() {
        return None;
    }
    let args = rest.split_whitespace().map(str::to_owned).collect();
    Some((program.to_owned(), args))
}

/// How a command ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    /// The shell exited. `None` after a signal.
    Exited(Option<i32>),
    Timeout,
    Cancelled,
    /// The shell did not start.
    SpawnFailed(String),
}

/// A chunk of output: the byte offset of its first byte in the combined stream, and the bytes.
pub type OutputChunk = (u64, Vec<u8>);

/// Wait until the cancel flag is `true` (or the sender is gone).
pub async fn cancelled(rx: &mut watch::Receiver<bool>) {
    loop {
        if *rx.borrow_and_update() {
            return;
        }
        if rx.changed().await.is_err() {
            // The sender is gone: nobody can cancel any more. Never finish.
            std::future::pending::<()>().await;
        }
    }
}

/// Kill a process and its group. On Unix the child leads its own process group.
fn kill_tree(pid: Option<u32>) {
    let Some(pid) = pid else { return };
    #[cfg(unix)]
    {
        use nix::sys::signal::{Signal, killpg};
        use nix::unistd::Pid;
        let _ = killpg(Pid::from_raw(pid as i32), Signal::SIGKILL);
    }
    #[cfg(windows)]
    {
        let _ = std::process::Command::new("taskkill")
            .args(["/PID", &pid.to_string(), "/T", "/F"])
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status();
    }
}

/// Run `command` in `checkout`. `cache_dir` becomes `PERRY_CACHE_DIR` for the command. Output goes to `output` (and to `.perry-exec/last.log`). It
/// returns after the shell ended and the output is drained.
pub async fn run_command(
    shell: &ShellSpec,
    checkout: &Path,
    command: &str,
    cache_dir: Option<&Path>,
    timeout: Duration,
    mut cancel: watch::Receiver<bool>,
    output: mpsc::Sender<OutputChunk>,
) -> Outcome {
    let log = ensure_control_dir(checkout).ok().and_then(|control| {
        let path = control.join(LAST_LOG);
        let _ = std::fs::remove_file(&path);
        std::fs::File::create_new(path).ok()
    });

    let (reader, writer) = match std::io::pipe() {
        Ok(pair) => pair,
        Err(e) => return Outcome::SpawnFailed(format!("pipe: {e}")),
    };
    let writer_err = match writer.try_clone() {
        Ok(w) => w,
        Err(e) => return Outcome::SpawnFailed(format!("pipe: {e}")),
    };
    let mut cmd = Command::new(&shell.program);
    cmd.args(&shell.args);
    #[cfg(windows)]
    if shell.program.eq_ignore_ascii_case("cmd") {
        cmd.raw_arg(command);
    } else {
        cmd.arg(command);
    }
    #[cfg(not(windows))]
    cmd.arg(command);
    cmd.envs(shell.child_env());
    if let Some(cache) = cache_dir {
        cmd.env(crate::config::CACHE_ENV, cache);
    }
    cmd.current_dir(checkout)
        .stdin(Stdio::null())
        .stdout(Stdio::from(writer))
        .stderr(Stdio::from(writer_err))
        .kill_on_drop(true);
    #[cfg(unix)]
    cmd.process_group(0);
    let spawned = cmd.spawn();
    // Drop the command: it holds the write ends of the pipe in this process.
    drop(cmd);
    let mut child = match spawned {
        Ok(child) => child,
        Err(e) => return Outcome::SpawnFailed(format!("cannot start {}: {e}", shell.program)),
    };
    let pid = child.id();

    let reader_task = tokio::task::spawn_blocking(move || pump(reader, log, output));

    let outcome = tokio::select! {
        status = child.wait() => match status {
            Ok(status) => Outcome::Exited(status.code()),
            Err(e) => Outcome::SpawnFailed(format!("wait: {e}")),
        },
        () = tokio::time::sleep(timeout) => {
            kill_tree(pid);
            let _ = child.wait().await;
            Outcome::Timeout
        }
        () = cancelled(&mut cancel) => {
            kill_tree(pid);
            let _ = child.wait().await;
            Outcome::Cancelled
        }
    };

    // The output ends when no process holds the pipe. A background process of the command can
    // hold it. Then we kill the group after a short wait.
    let mut reader_task = reader_task;
    if tokio::time::timeout(DRAIN_GRACE, &mut reader_task)
        .await
        .is_err()
    {
        kill_tree(pid);
        let _ = tokio::time::timeout(DRAIN_GRACE, &mut reader_task).await;
    }
    outcome
}

/// Read the pipe until it ends. Runs on a blocking thread.
fn pump(
    mut reader: std::io::PipeReader,
    mut log: Option<std::fs::File>,
    output: mpsc::Sender<OutputChunk>,
) {
    let mut buf = vec![0u8; 32 * 1024];
    let mut seq = 0u64;
    loop {
        match reader.read(&mut buf) {
            Ok(0) | Err(_) => break,
            Ok(n) => {
                if let Some(file) = log.as_mut()
                    && file.write_all(&buf[..n]).is_err()
                {
                    log = None;
                }
                if output.blocking_send((seq, buf[..n].to_vec())).is_err() {
                    // Nobody listens any more. Keep reading so the command does not block.
                }
                seq += n as u64;
            }
        }
    }
}

#[cfg(test)]
mod shell_tests {
    use super::{expand_env, parse_shell_command};
    use std::collections::BTreeMap;

    #[cfg(not(windows))]
    #[test]
    fn path_token_is_expanded() {
        let mut env = BTreeMap::new();
        env.insert("PATH".to_owned(), "/opt/zig:$PATH".to_owned());
        env.insert("TWICE".to_owned(), "$PATH|$PATH".to_owned());
        env.insert("NOT".to_owned(), "$PATH_X $PATHS $HOME".to_owned());
        env.insert("PLAIN".to_owned(), "a b".to_owned());
        let out: BTreeMap<_, _> = expand_env(&env, Some("/usr/bin")).into_iter().collect();
        assert_eq!(out["PATH"], "/opt/zig:/usr/bin");
        assert_eq!(out["TWICE"], "/usr/bin|/usr/bin");
        assert_eq!(out["NOT"], "$PATH_X $PATHS $HOME");
        assert_eq!(out["PLAIN"], "a b");
        let none: BTreeMap<_, _> = expand_env(&env, None).into_iter().collect();
        assert_eq!(none["PATH"], "/opt/zig:");
    }

    #[cfg(windows)]
    #[test]
    fn path_token_is_expanded() {
        let mut env = BTreeMap::new();
        env.insert("PATH".to_owned(), r"E:\Zig;%Path%".to_owned());
        let out: BTreeMap<_, _> = expand_env(&env, Some(r"C:\Windows")).into_iter().collect();
        assert_eq!(out["PATH"], r"E:\Zig;C:\Windows");
    }

    #[test]
    fn shell_command_is_split() {
        let split = |t| parse_shell_command(t);
        assert_eq!(split("bash -lc"), Some(("bash".into(), vec!["-lc".into()])));
        assert_eq!(split("pwsh"), Some(("pwsh".into(), vec![])));
        assert_eq!(
            split(r#""C:\Program Files\Git\bin\bash.exe" -lc"#),
            Some((
                r"C:\Program Files\Git\bin\bash.exe".into(),
                vec!["-lc".into()]
            ))
        );
        assert_eq!(split(r#"  "a b"  "#), Some(("a b".into(), vec![])));
        assert_eq!(split(""), None);
        assert_eq!(split("   "), None);
        assert_eq!(split(r#""unclosed -lc"#), None);
        assert_eq!(split(r#""" -lc"#), None);
    }
}

#[cfg(all(test, unix))]
mod env_run_tests {
    use super::*;

    #[tokio::test]
    async fn a_command_gets_the_env_table() {
        let dir = tempfile::tempdir().unwrap();
        let mut env = BTreeMap::new();
        env.insert("PERRY_T_ONE".to_owned(), "one two".to_owned());
        env.insert("PERRY_T_PATH".to_owned(), "/zig:$PATH".to_owned());
        let shell = ShellSpec {
            program: "/bin/sh".into(),
            args: vec!["-c".into()],
            env,
        };
        let (_cancel_tx, cancel) = watch::channel(false);
        let (tx, mut rx) = mpsc::channel(16);
        let outcome = run_command(
            &shell,
            dir.path(),
            "printf '%s|%s' \"$PERRY_T_ONE\" \"$PERRY_T_PATH\"",
            None,
            Duration::from_secs(20),
            cancel,
            tx,
        )
        .await;
        assert_eq!(outcome, Outcome::Exited(Some(0)));
        let mut text = Vec::new();
        while let Some((_, chunk)) = rx.recv().await {
            text.extend(chunk);
        }
        let text = String::from_utf8(text).unwrap();
        let path = std::env::var("PATH").unwrap_or_default();
        assert_eq!(text, format!("one two|/zig:{path}"));
    }
}
