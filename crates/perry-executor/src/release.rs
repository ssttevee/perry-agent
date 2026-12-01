//! Download a release of the executor from GitHub (design-v8 section 8).
//!
//! The archive and `SHA256SUMS` come from the same release. The program checks the digest
//! of the archive before it unpacks anything.

use std::path::{Path, PathBuf};
use std::time::Duration;

use sha2::{Digest, Sha256};

use crate::error::{Error, Result, format_error_chain};

/// The default place of the release files. `PERRY_EXECUTOR_RELEASE_URL` replaces it (the
/// install script uses the same variable). The files of version `X` are in `<base>/vX/`.
pub const DEFAULT_RELEASE_URL: &str = "https://github.com/ssttevee/perry-agent/releases/download";

/// The environment variable that replaces [`DEFAULT_RELEASE_URL`].
pub const RELEASE_URL_ENV: &str = "PERRY_EXECUTOR_RELEASE_URL";

/// The most time a download can take.
const DOWNLOAD_TIMEOUT: Duration = Duration::from_secs(600);

/// The release target of this build, for example `aarch64-apple-darwin`.
pub fn current_target() -> Result<&'static str> {
    let target = match (std::env::consts::OS, std::env::consts::ARCH) {
        ("macos", "aarch64") => "aarch64-apple-darwin",
        ("macos", "x86_64") => "x86_64-apple-darwin",
        ("linux", "aarch64") => "aarch64-unknown-linux-musl",
        ("linux", "x86_64") => "x86_64-unknown-linux-musl",
        ("windows", "aarch64") => "aarch64-pc-windows-msvc",
        ("windows", "x86_64") => "x86_64-pc-windows-msvc",
        (os, arch) => {
            return Err(Error::Upgrade(format!(
                "there is no release for {os} on {arch}"
            )));
        }
    };
    Ok(target)
}

/// The file name of the archive: `.zip` for Windows, `.tar.gz` for the others.
pub fn archive_name(version: &str, target: &str) -> String {
    let ext = if target.contains("windows") {
        "zip"
    } else {
        "tar.gz"
    };
    format!("perry-executor-{version}-{target}.{ext}")
}

/// The name of the program in the archive.
pub fn program_name(target: &str) -> &'static str {
    if target.contains("windows") {
        "perry-executor.exe"
    } else {
        "perry-executor"
    }
}

/// A version is digits, letters, dots, dashes and `+`. It goes into a URL and a file name.
pub fn valid_version(version: &str) -> bool {
    !version.is_empty()
        && version.len() <= 64
        && version
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '+'))
        && version.chars().next().is_some_and(|c| c.is_ascii_digit())
}

/// Find the digest of `file` in the text of a `SHA256SUMS` file. A `*` before the name (the
/// binary mode of `sha256sum`) is allowed.
pub fn find_digest(sums: &str, file: &str) -> Option<String> {
    sums.lines().find_map(|line| {
        let mut parts = line.split_whitespace();
        let digest = parts.next()?;
        let name = parts.next()?.trim_start_matches('*');
        (name == file && digest.len() == 64 && digest.chars().all(|c| c.is_ascii_hexdigit()))
            .then(|| digest.to_ascii_lowercase())
    })
}

pub fn sha256_hex(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    digest.iter().map(|b| format!("{b:02x}")).collect()
}

async fn fetch(client: &reqwest::Client, url: &str) -> Result<Vec<u8>> {
    let response = client.get(url).send().await.map_err(|e| {
        Error::Upgrade(format!("cannot download {url}: {}", format_error_chain(&e)))
    })?;
    if !response.status().is_success() {
        return Err(Error::Upgrade(format!(
            "cannot download {url}: the server answers {}",
            response.status()
        )));
    }
    response
        .bytes()
        .await
        .map(|b| b.to_vec())
        .map_err(|e| Error::Upgrade(format!("cannot download {url}: {}", format_error_chain(&e))))
}

/// Unpack an archive with the system `tar` (Linux, macOS and Windows 10 or later have it, and
/// the Windows one reads zip files) and find the program in it.
fn unpack(archive: &Path, dir: &Path, program: &str) -> Result<PathBuf> {
    let out = std::process::Command::new("tar")
        .arg("-xf")
        .arg(archive)
        .arg("-C")
        .arg(dir)
        .output()
        .map_err(|e| Error::Upgrade(format!("cannot run tar to unpack the archive: {e}")))?;
    if !out.status.success() {
        return Err(Error::Upgrade(format!(
            "cannot unpack the archive: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        )));
    }
    find_file(dir, program).ok_or_else(|| Error::Upgrade(format!("the archive has no {program}")))
}

fn find_file(dir: &Path, name: &str) -> Option<PathBuf> {
    for entry in std::fs::read_dir(dir).ok()?.flatten() {
        let path = entry.path();
        let kind = entry.file_type().ok()?;
        if kind.is_dir() {
            if let Some(found) = find_file(&path, name) {
                return Some(found);
            }
        } else if kind.is_file() && entry.file_name() == name {
            return Some(path);
        }
    }
    None
}

/// Download the release `version` for `target` from `<base_url>/v<version>/`, check the digest
/// of the archive, unpack it into `dir` (an empty directory) and return the path of the
/// program. It makes no other change.
pub async fn download(
    base_url: &str,
    version: &str,
    target: &str,
    dir: &Path,
    client: &reqwest::Client,
) -> Result<PathBuf> {
    if !valid_version(version) {
        return Err(Error::Upgrade(format!("{version:?} is not a version")));
    }
    let base = format!("{}/v{version}", base_url.trim_end_matches('/'));
    let archive = archive_name(version, target);
    let sums = fetch(client, &format!("{base}/SHA256SUMS")).await?;
    let sums = String::from_utf8_lossy(&sums);
    let expected = find_digest(&sums, &archive)
        .ok_or_else(|| Error::Upgrade(format!("SHA256SUMS has no entry for {archive}")))?;
    let bytes = fetch(client, &format!("{base}/{archive}")).await?;
    let actual = sha256_hex(&bytes);
    if actual != expected {
        return Err(Error::Upgrade(format!(
            "the checksum of {archive} does not match (expected {expected}, got {actual})"
        )));
    }
    let file = dir.join(&archive);
    std::fs::write(&file, &bytes)?;
    let unpacked = dir.join("unpacked");
    std::fs::create_dir_all(&unpacked)?;
    unpack(&file, &unpacked, program_name(target))
}

/// The HTTP client for downloads.
pub fn client() -> Result<reqwest::Client> {
    reqwest::Client::builder()
        .use_rustls_tls()
        .timeout(DOWNLOAD_TIMEOUT)
        .user_agent(format!("perry-executor/{}", crate::VERSION))
        .build()
        .map_err(|e| Error::Upgrade(format!("cannot make an HTTP client: {e}")))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn archive_names_follow_the_release() {
        assert_eq!(
            archive_name("0.0.1", "aarch64-apple-darwin"),
            "perry-executor-0.0.1-aarch64-apple-darwin.tar.gz"
        );
        assert_eq!(
            archive_name("0.0.1", "x86_64-pc-windows-msvc"),
            "perry-executor-0.0.1-x86_64-pc-windows-msvc.zip"
        );
        assert_eq!(program_name("x86_64-pc-windows-msvc"), "perry-executor.exe");
        assert_eq!(program_name("aarch64-apple-darwin"), "perry-executor");
        assert!(current_target().is_ok());
    }

    #[test]
    fn versions_are_checked() {
        assert!(valid_version("0.0.1"));
        assert!(valid_version("1.2.3-rc.1+abc"));
        assert!(!valid_version(""));
        assert!(!valid_version("../x"));
        assert!(!valid_version("1/2"));
        assert!(!valid_version("v1"));
    }

    #[test]
    fn digests_are_found_in_sha256sums() {
        let a = "a".repeat(64);
        let b = "B".repeat(64);
        let sums = format!("{a}  one.tar.gz\n{b} *two.tar.gz\nshort  three\n");
        assert_eq!(find_digest(&sums, "one.tar.gz"), Some(a));
        assert_eq!(find_digest(&sums, "two.tar.gz"), Some("b".repeat(64)));
        assert_eq!(find_digest(&sums, "three"), None);
        assert_eq!(find_digest(&sums, "four"), None);
    }

    #[test]
    fn sha256_of_empty_input() {
        assert_eq!(
            sha256_hex(b""),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
    }
}
