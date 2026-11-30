//! What this machine reports in `hello` and when it enrolls.

use std::path::Path;

use perry_protocol::executor::ExecutorCapabilities;
use tokio::process::Command;

use crate::exec::ShellSpec;
use crate::git::git_version;

/// Is there an executable with this name on `PATH`?
pub fn on_path(name: &str) -> bool {
    let Some(path) = std::env::var_os("PATH") else {
        return false;
    };
    std::env::split_paths(&path).any(|dir| {
        let file = dir.join(name);
        is_file(&file) || (cfg!(windows) && is_file(&dir.join(format!("{name}.exe"))))
    })
}

fn is_file(path: &Path) -> bool {
    path.metadata().is_ok_and(|m| m.is_file())
}

async fn hostname() -> String {
    if let Ok(out) = Command::new("hostname").output().await
        && out.status.success()
    {
        let text = String::from_utf8_lossy(&out.stdout).trim().to_owned();
        if !text.is_empty() {
            return text;
        }
    }
    for var in ["HOSTNAME", "COMPUTERNAME"] {
        if let Ok(value) = std::env::var(var)
            && !value.is_empty()
        {
            return value;
        }
    }
    if let Ok(text) = std::fs::read_to_string("/etc/hostname") {
        let text = text.trim();
        if !text.is_empty() {
            return text.to_owned();
        }
    }
    "unknown".to_owned()
}

pub async fn detect(shell: &ShellSpec) -> ExecutorCapabilities {
    ExecutorCapabilities {
        os: std::env::consts::OS.to_owned(),
        arch: std::env::consts::ARCH.to_owned(),
        hostname: hostname().await,
        shell: Some(shell.program.clone()),
        git_version: git_version().await,
        docker: on_path("docker"),
        mise: on_path("mise"),
    }
}
