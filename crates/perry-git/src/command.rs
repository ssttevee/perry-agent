use std::ffi::{OsStr, OsString};
use std::path::Path;
use std::process::{Output, Stdio};

use tokio::process::Command;

use crate::error::{Error, Result};

/// Runs git commands. Holds the extra environment for each child process.
#[derive(Debug, Clone, Default)]
pub struct Git {
    env: Vec<(OsString, OsString)>,
}

impl Git {
    /// Make a runner that uses the process environment only.
    pub fn new() -> Self {
        Self::default()
    }

    /// Add one environment variable for each git process.
    ///
    /// A later value for the same name replaces an earlier value.
    #[must_use]
    pub fn with_env(mut self, key: impl Into<OsString>, value: impl Into<OsString>) -> Self {
        self.env.push((key.into(), value.into()));
        self
    }

    /// Run git and return the raw output, also when git fails.
    pub(crate) async fn output(&self, cwd: Option<&Path>, args: &[&OsStr]) -> Result<Output> {
        let mut cmd = Command::new("git");
        cmd.args(args)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .env("GIT_TERMINAL_PROMPT", "0")
            .kill_on_drop(true);
        for (key, value) in &self.env {
            cmd.env(key, value);
        }
        if let Some(cwd) = cwd {
            cmd.current_dir(cwd);
        }
        tracing::debug!(subcommand = ?args.first(), "run git");
        cmd.output().await.map_err(Error::Spawn)
    }

    /// Run git and fail if the exit code is not zero. Return standard output.
    pub(crate) async fn run(&self, cwd: Option<&Path>, args: &[&OsStr]) -> Result<Vec<u8>> {
        let out = self.output(cwd, args).await?;
        if out.status.success() {
            Ok(out.stdout)
        } else {
            Err(command_error(args, &out))
        }
    }

    /// Run git and return trimmed standard output as text.
    pub(crate) async fn run_text(&self, cwd: Option<&Path>, args: &[&OsStr]) -> Result<String> {
        let out = self.run(cwd, args).await?;
        Ok(String::from_utf8_lossy(&out).trim().to_owned())
    }
}

pub(crate) fn command_error(args: &[&OsStr], out: &Output) -> Error {
    Error::Command {
        subcommand: args
            .first()
            .map(|a| a.to_string_lossy().into_owned())
            .unwrap_or_default(),
        code: out
            .status
            .code()
            .map_or_else(|| "signal".to_owned(), |c| c.to_string()),
        stderr: String::from_utf8_lossy(&out.stderr).trim().to_owned(),
    }
}

/// Reject a revision or branch name that git could read as an option.
pub(crate) fn check_ref_arg(name: &str, what: &str) -> Result<()> {
    if name.is_empty() || name.starts_with('-') || name.contains('\0') {
        return Err(Error::InvalidInput(format!("bad {what}: {name:?}")));
    }
    Ok(())
}

/// Shorthand to build an argument list.
macro_rules! args {
    ($($a:expr),* $(,)?) => {
        &[$(::std::convert::AsRef::<::std::ffi::OsStr>::as_ref(&$a)),*]
    };
}
pub(crate) use args;

impl Git {
    /// Run git and read at most `cap` bytes of standard output.
    ///
    /// Git stops (it is killed) when the output is longer. The second value of the result
    /// is `true` in that case. A process that ends with a code that is not in `ok_codes`
    /// fails, unless the output was cut.
    pub(crate) async fn run_capped(
        &self,
        cwd: Option<&Path>,
        args: &[&OsStr],
        cap: usize,
        ok_codes: &[i32],
    ) -> Result<(Vec<u8>, bool)> {
        use tokio::io::AsyncReadExt;

        let mut cmd = Command::new("git");
        cmd.args(args)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .env("GIT_TERMINAL_PROMPT", "0")
            .kill_on_drop(true);
        for (key, value) in &self.env {
            cmd.env(key, value);
        }
        if let Some(cwd) = cwd {
            cmd.current_dir(cwd);
        }
        tracing::debug!(subcommand = ?args.first(), "run git (capped)");
        let mut child = cmd.spawn().map_err(Error::Spawn)?;
        let mut stdout = child.stdout.take().expect("stdout is piped");
        let mut stderr = child.stderr.take().expect("stderr is piped");
        let limit = u64::try_from(cap).unwrap_or(u64::MAX).saturating_add(1);
        let mut out = Vec::new();
        // Read standard error in its own task. If git fills a pipe that nobody reads, it blocks.
        let err_task = tokio::spawn(async move {
            let mut buf = Vec::new();
            let _ = (&mut stderr).take(64 * 1024).read_to_end(&mut buf).await;
            buf
        });
        let read_out = (&mut stdout).take(limit).read_to_end(&mut out).await;
        read_out.map_err(Error::Io)?;
        let truncated = out.len() > cap;
        if truncated {
            out.truncate(cap);
            let _ = child.start_kill();
            let _ = child.wait().await;
            err_task.abort();
            return Ok((out, true));
        }
        let status = child.wait().await.map_err(Error::Io)?;
        let err_text = err_task.await.unwrap_or_default();
        let code = status.code();
        if code.is_some_and(|c| ok_codes.contains(&c)) {
            Ok((out, false))
        } else {
            Err(Error::Command {
                subcommand: args
                    .first()
                    .map(|a| a.to_string_lossy().into_owned())
                    .unwrap_or_default(),
                code: code.map_or_else(|| "signal".to_owned(), |c| c.to_string()),
                stderr: String::from_utf8_lossy(&err_text).trim().to_owned(),
            })
        }
    }
}
