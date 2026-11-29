//! Files with secrets: the owner list of `auth.json` and the git credential file.
//!
//! The runner writes each file with a temporary file and a rename. It refuses to follow a
//! symbolic link. It never logs a value.

use std::collections::BTreeSet;
use std::io::Write;
use std::path::{Path, PathBuf};

use perry_protocol::runner::GitCredential;

use super::OpError;

/// The list of provider names whose `auth.json` entries Perry owns.
pub const AUTH_OWNED: &str = ".config/.perry-auth-owned.json";
/// The git credential file (git credential-store format).
pub const GIT_CREDENTIALS: &str = ".config/git-credentials";

fn invalid(message: impl Into<String>) -> OpError {
    OpError::new("invalid_input", message)
}

fn failed(message: impl Into<String>) -> OpError {
    OpError::new("secrets_failed", message)
}

/// The environment variables that make git use the credential file.
/// `ws_root` is the workspace root of the runner.
pub fn git_env(ws_root: &Path) -> [(&'static str, String); 3] {
    [
        ("GIT_CONFIG_COUNT", "1".to_owned()),
        ("GIT_CONFIG_KEY_0", "credential.helper".to_owned()),
        (
            "GIT_CONFIG_VALUE_0",
            format!(
                "store --file={}",
                shell_quote(&ws_root.join(GIT_CREDENTIALS).display().to_string())
            ),
        ),
    ]
}

/// Quote a text for `sh`. Git runs a credential helper through a shell, so a path with a space
/// or a shell character must be quoted.
fn shell_quote(text: &str) -> String {
    format!("'{}'", text.replace('\'', "'\\''"))
}

/// Check a provider name: 1 to 128 characters of `A-Z`, `a-z`, `0-9`, `.`, `_` and `-`.
pub fn check_provider(name: &str) -> Result<(), OpError> {
    let ok = (1..=128).contains(&name.len())
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'));
    if ok {
        Ok(())
    } else {
        Err(invalid("a provider name is not valid"))
    }
}

/// Check a credential: a host name and a value without control characters.
pub fn check_credential(c: &GitCredential) -> Result<(), OpError> {
    let host_ok = (1..=255).contains(&c.host.len())
        && c.host
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b':'));
    if !host_ok {
        return Err(invalid("a git host is not valid"));
    }
    let text_ok = |s: &str| !s.is_empty() && !s.chars().any(char::is_control);
    if !text_ok(&c.username) || !text_ok(&c.password) {
        return Err(invalid("a git credential is not valid"));
    }
    Ok(())
}

fn encode(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for b in text.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_' | b'~') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

/// The content of the git credential file.
pub fn render_git_credentials(credentials: &[GitCredential]) -> String {
    let mut out = String::new();
    for c in credentials {
        out.push_str(&format!(
            "https://{}:{}@{}\n",
            encode(&c.username),
            encode(&c.password),
            c.host.to_ascii_lowercase()
        ));
    }
    out
}

/// Write a file under the root. Refuse a symbolic link in the parent or at the target.
pub fn write_file(root: &Path, rel: &str, bytes: &[u8], mode: u32) -> Result<(), OpError> {
    let dest: PathBuf = root.join(rel);
    let parent = dest.parent().expect("a secret path has a parent");
    std::fs::create_dir_all(parent)
        .map_err(|e| failed(format!("cannot make the directory: {e}")))?;
    for p in [parent, dest.as_path()] {
        match std::fs::symlink_metadata(p) {
            Ok(m) if m.file_type().is_symlink() => {
                return Err(failed("a secret file path is a symbolic link"));
            }
            Ok(_) | Err(_) => {}
        }
    }
    let name = dest
        .file_name()
        .expect("a secret path has a name")
        .to_string_lossy();
    let tmp = parent.join(format!(".{name}.perry-tmp"));
    let _ = std::fs::remove_file(&tmp);
    let result = (|| {
        let mut opts = std::fs::OpenOptions::new();
        opts.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(mode);
        }
        #[cfg(not(unix))]
        let _ = mode;
        let mut f = opts.open(&tmp)?;
        f.write_all(bytes)?;
        f.sync_all()?;
        std::fs::rename(&tmp, &dest)
    })();
    if let Err(e) = result {
        let _ = std::fs::remove_file(&tmp);
        return Err(failed(format!("cannot write a secret file: {e}")));
    }
    Ok(())
}

/// Read the list of owned provider names. A missing file gives an empty set.
pub fn read_owned(root: &Path) -> Result<BTreeSet<String>, OpError> {
    let bytes = match std::fs::read(root.join(AUTH_OWNED)) {
        Ok(b) => b,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(BTreeSet::new()),
        Err(e) => return Err(failed(format!("cannot read the owner list: {e}"))),
    };
    let value: serde_json::Value =
        serde_json::from_slice(&bytes).map_err(|_| failed("the owner list is not valid JSON"))?;
    let list = value
        .get("providers")
        .and_then(|v| v.as_array())
        .ok_or_else(|| failed("the owner list has no `providers` array"))?;
    Ok(list
        .iter()
        .filter_map(|v| v.as_str().map(str::to_owned))
        .collect())
}

/// Write the list of owned provider names.
pub fn write_owned(root: &Path, owned: &BTreeSet<String>) -> Result<(), OpError> {
    let mut bytes = serde_json::to_vec_pretty(&serde_json::json!({ "providers": owned }))
        .expect("a JSON value always serializes");
    bytes.push(b'\n');
    write_file(root, AUTH_OWNED, &bytes, 0o600)
}
