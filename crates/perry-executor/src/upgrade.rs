//! `perry-executor upgrade`: replace the program of the executor with a new one
//! (design-v8 section 8).
//!
//! # Steps
//!
//! 1. Get the new program: from `--binary <path>`, or from a release (see [`crate::release`]).
//! 2. Copy it next to the installed program, and run `<copy> --version`. A copy that does not
//!    run is deleted. Nothing else changes.
//! 3. If no `run` process holds the root lock, swap the files now.
//! 4. Otherwise write the request file `<root>/upgrade-request.json`. The `run` process reads
//!    it, refuses new execs, waits until the running execs end, and swaps. The `upgrade`
//!    command does not wait, so it can run inside a command of the executor itself.
//!
//! # The swap
//!
//! - Linux and macOS: rename the new program over the installed one, and `exec` it with the
//!   same arguments. The process id stays the same, so systemd and launchd keep their handle.
//! - Windows: rename the running `.exe` to `.old`, move the new one in, start it, and exit.
//!   The next start deletes `.old`. If a step fails, the old program comes back.
//!
//! Open terminals end at the swap, like at any restart. Execs do not: the swap waits for them.

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

use crate::error::{Error, Result};
use crate::prune::RunLock;

/// The request file in the root directory.
pub const REQUEST_FILE: &str = "upgrade-request.json";

/// The file in the root directory with the path of the program of the running executor.
pub const EXE_FILE: &str = "executor.exe-path";

/// How often `run` looks for a request.
pub const POLL_INTERVAL: Duration = Duration::from_millis(500);

/// The time between the last exec and the swap. The last messages go to the server in it.
pub const FLUSH_GRACE: Duration = Duration::from_secs(1);

/// The time that `<new program> --version` can take.
const VERSION_TIMEOUT: Duration = Duration::from_secs(15);

/// What `upgrade` leaves for `run`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Request {
    /// The new program, next to the installed one.
    pub staged: PathBuf,
    /// The installed program that the new one replaces.
    pub target: PathBuf,
    /// The version that `--version` of the new program printed.
    pub version: String,
}

/// What the `upgrade` command did.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Outcome {
    /// No executor runs. The files are swapped.
    Swapped { version: String },
    /// A running executor swaps when no exec runs.
    Requested { version: String },
}

// ---------------------------------------------------------------------------------------
// Check and stage
// ---------------------------------------------------------------------------------------

/// Start `<path> --version`. On Linux a spawn can fail with `ETXTBSY` (text file busy) just
/// after this process wrote the file: another thread can fork at the same time, and the
/// child holds the write handle until its `exec`. The handle goes away at once, so try
/// again for a short time.
fn spawn_version(path: &Path) -> std::io::Result<std::process::Child> {
    const ETXTBSY: i32 = 26;
    let mut tries = 0;
    loop {
        let result = std::process::Command::new(path)
            .arg("--version")
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::null())
            .spawn();
        match result {
            Err(e)
                if cfg!(target_os = "linux") && e.raw_os_error() == Some(ETXTBSY) && tries < 20 =>
            {
                tries += 1;
                std::thread::sleep(Duration::from_millis(50));
            }
            other => return other,
        }
    }
}

/// Run `<path> --version`. It must exit with 0 and print `perry-executor <version>`. Returns
/// the version.
pub fn check_binary(path: &Path) -> Result<String> {
    let mut child = spawn_version(path)
        .map_err(|e| Error::Upgrade(format!("cannot run {}: {e}", path.display())))?;
    let started = Instant::now();
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) if started.elapsed() > VERSION_TIMEOUT => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(Error::Upgrade(format!(
                    "{} --version did not end in {} seconds",
                    path.display(),
                    VERSION_TIMEOUT.as_secs()
                )));
            }
            Ok(None) => std::thread::sleep(Duration::from_millis(20)),
            Err(e) => return Err(Error::Upgrade(format!("cannot wait for the program: {e}"))),
        }
    };
    let mut text = String::new();
    if let Some(mut out) = child.stdout.take() {
        use std::io::Read as _;
        let _ = out.by_ref().take(4096).read_to_string(&mut text);
    }
    if !status.success() {
        return Err(Error::Upgrade(format!(
            "{} --version failed ({status})",
            path.display()
        )));
    }
    parse_version_line(&text).ok_or_else(|| {
        Error::Upgrade(format!(
            "{} is not a perry-executor program (its --version says {:?})",
            path.display(),
            text.lines().next().unwrap_or("")
        ))
    })
}

/// Get `X` from a text that starts with `perry-executor X`.
pub fn parse_version_line(text: &str) -> Option<String> {
    let line = text.lines().next()?.trim();
    let version = line.strip_prefix("perry-executor ")?.trim();
    (!version.is_empty()).then(|| version.to_owned())
}

/// The path of the staged program: next to the installed one, with `.new-<tag>` before the
/// extension (so that Windows still runs it as a program). The tag is different for each
/// upgrade, so that two upgrades do not share a file.
pub fn staged_path(target: &Path, tag: &str) -> PathBuf {
    sibling(target, &format!(".new-{tag}"), false)
}

/// The staged programs and part files next to `target`. Tests use it to check that nothing
/// stays after a failure.
pub fn staged_files(target: &Path) -> Vec<PathBuf> {
    let Some(dir) = target.parent() else {
        return Vec::new();
    };
    let prefix = sibling(target, ".new-", false);
    let prefix = prefix
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    // `sibling` puts the mark before the extension: compare the stem part only.
    let prefix = prefix.split(".new-").next().unwrap_or("").to_owned() + ".new-";
    std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| e.file_name().to_string_lossy().starts_with(&prefix))
        .map(|e| e.path())
        .collect()
}

/// The path of the saved old program: the installed name and `.old`.
pub fn old_path(target: &Path) -> PathBuf {
    sibling(target, ".old", true)
}

fn sibling(target: &Path, mark: &str, after_extension: bool) -> PathBuf {
    let name = target
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| "perry-executor".into());
    let new_name = match (after_extension, name.rsplit_once('.')) {
        (false, Some((stem, ext))) if !stem.is_empty() => format!("{stem}{mark}.{ext}"),
        _ => format!("{name}{mark}"),
    };
    target.with_file_name(new_name)
}

/// Copy the new program next to the installed one and check that it runs. Returns the
/// staged path and the version. On a failure it leaves no file.
pub fn stage(source: &Path, target: &Path) -> Result<(PathBuf, String)> {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    let staged = staged_path(target, &format!("{}-{nanos}", std::process::id()));
    let part = sibling(&staged, ".part", true);
    let result = (|| {
        std::fs::copy(source, &part).map_err(|e| {
            Error::Upgrade(format!(
                "cannot copy {} to {}: {e}",
                source.display(),
                part.display()
            ))
        })?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&part, std::fs::Permissions::from_mode(0o755))?;
        }
        std::fs::rename(&part, &staged)?;
        check_binary(&staged)
    })();
    match result {
        Ok(version) => Ok((staged, version)),
        Err(e) => {
            let _ = std::fs::remove_file(&part);
            let _ = std::fs::remove_file(&staged);
            Err(e)
        }
    }
}

// ---------------------------------------------------------------------------------------
// The request file
// ---------------------------------------------------------------------------------------

pub fn request_path(root: &Path) -> PathBuf {
    root.join(REQUEST_FILE)
}

/// Write the request. The file appears whole or not at all. A new request replaces an old one.
pub fn write_request(root: &Path, request: &Request) -> Result<()> {
    std::fs::create_dir_all(root)?;
    let text = serde_json::to_string_pretty(request)
        .map_err(|e| Error::Upgrade(format!("cannot write the request: {e}")))?;
    let part = root.join(format!("{REQUEST_FILE}.{}.part", std::process::id()));
    std::fs::write(&part, text)?;
    if let Err(e) = std::fs::rename(&part, request_path(root)) {
        let _ = std::fs::remove_file(&part);
        return Err(e.into());
    }
    Ok(())
}

/// Read the request. A missing or broken file gives `None`.
pub fn read_request(root: &Path) -> Option<Request> {
    let text = std::fs::read_to_string(request_path(root)).ok()?;
    serde_json::from_str(&text).ok()
}

pub fn clear_request(root: &Path) {
    let _ = std::fs::remove_file(request_path(root));
}

/// `run` calls it at the start: it records the path of its program, so that `upgrade` finds
/// the right file even when it starts from another copy.
pub fn record_exe(root: &Path, exe: &Path) -> Result<()> {
    std::fs::write(root.join(EXE_FILE), exe.to_string_lossy().as_bytes())?;
    Ok(())
}

/// The path of the program of the running executor, if one recorded it.
pub fn recorded_exe(root: &Path) -> Option<PathBuf> {
    let text = std::fs::read_to_string(root.join(EXE_FILE)).ok()?;
    let text = text.trim();
    (!text.is_empty()).then(|| PathBuf::from(text))
}

// ---------------------------------------------------------------------------------------
// The swap
// ---------------------------------------------------------------------------------------

/// Windows steps, part 1: rename the installed program to `.old` and move the staged program
/// in. If the second step fails, the old program comes back. Returns the path of `.old`.
/// The steps use only renames, so they work while the program runs. They are the same on all
/// systems, so that tests can check them.
pub fn swap_with_backup(target: &Path, staged: &Path) -> std::io::Result<PathBuf> {
    let old = old_path(target);
    // An `.old` from an earlier upgrade can stay when the program ran. Remove it if we can.
    let _ = std::fs::remove_file(&old);
    std::fs::rename(target, &old)?;
    if let Err(e) = std::fs::rename(staged, target) {
        let _ = std::fs::rename(&old, target);
        return Err(e);
    }
    Ok(old)
}

/// Put the old program back after [`swap_with_backup`]. The staged program goes to its
/// place again, if it can.
pub fn restore_backup(target: &Path, old: &Path, staged: &Path) -> std::io::Result<()> {
    let _ = std::fs::rename(target, staged);
    std::fs::rename(old, target)
}

/// Windows steps, part 2: swap, then `start` the new program. If `start` fails, the old
/// program comes back. On success the caller exits.
pub fn windows_swap(
    target: &Path,
    staged: &Path,
    start: impl FnOnce() -> std::io::Result<()>,
) -> Result<()> {
    let old = swap_with_backup(target, staged)
        .map_err(|e| Error::Upgrade(format!("cannot swap the programs: {e}")))?;
    if let Err(e) = start() {
        return match restore_backup(target, &old, staged) {
            Ok(()) => Err(Error::Upgrade(format!(
                "the new program did not start ({e}). The old program is back."
            ))),
            Err(r) => Err(Error::Upgrade(format!(
                "the new program did not start ({e}), and the old program is at {} ({r})",
                old.display()
            ))),
        };
    }
    Ok(())
}

/// Delete the `.old` program that a Windows upgrade left. `run` calls it at the start.
pub fn cleanup_old(target: &Path) {
    let old = old_path(target);
    if old.exists() {
        match std::fs::remove_file(&old) {
            Ok(()) => tracing::info!("removed {}", old.display()),
            Err(e) => tracing::warn!("cannot remove {}: {e}", old.display()),
        }
    }
}

/// Replace the installed program with the staged one when no executor runs.
pub fn install_staged(target: &Path, staged: &Path) -> Result<()> {
    #[cfg(unix)]
    {
        std::fs::rename(staged, target)
            .map_err(|e| Error::Upgrade(format!("cannot replace {}: {e}", target.display())))
    }
    #[cfg(not(unix))]
    {
        // The `upgrade` process can be the installed program itself: rename it, do not
        // overwrite it. `.old` goes at the next start of the executor.
        swap_with_backup(target, staged)
            .map(|_| ())
            .map_err(|e| Error::Upgrade(format!("cannot replace {}: {e}", target.display())))
    }
}

/// Swap the programs and start the new one with `args` (the arguments of the running
/// executor, without the program name). It does not return when it works: on Unix the process
/// becomes the new program, on Windows the process exits. It returns an error when the
/// executor must go on or stop. The request file is deleted first, so that a new program does
/// not read it again.
pub fn apply(
    root: &Path,
    request: &Request,
    args: Vec<OsString>,
    lock: RunLock,
) -> Result<std::convert::Infallible> {
    clear_request(root);
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt as _;
        // The lock file is close-on-exec, so the new program takes the lock again.
        let _lock = lock;
        let (target, staged) = (&request.target, &request.staged);
        // Keep the old program under `.old` (a hard link: the target never goes missing).
        // If `exec` fails, it comes back. The new program deletes `.old` when it starts.
        let old = old_path(target);
        let _ = std::fs::remove_file(&old);
        std::fs::hard_link(target, &old)
            .map_err(|e| Error::Upgrade(format!("cannot save the old program: {e}")))?;
        if let Err(e) = std::fs::rename(staged, target) {
            let _ = std::fs::remove_file(&old);
            return Err(Error::Upgrade(format!(
                "cannot replace {}: {e}",
                target.display()
            )));
        }
        let error = std::process::Command::new(target).args(&args).exec();
        let back = restore_backup(target, &old, staged);
        Err(Error::Upgrade(format!(
            "cannot start {}: {error}{}",
            target.display(),
            match back {
                Ok(()) => ". The old program is back.".to_owned(),
                Err(e) => format!(". The old program is at {} ({e}).", old.display()),
            }
        )))
    }
    #[cfg(not(unix))]
    {
        // Keep the lock until the new program runs. The new program waits for the lock
        // (`PERRY_EXECUTOR_UPGRADE=1`), so no other process can take it in between.
        windows_swap(&request.target, &request.staged, || {
            std::process::Command::new(&request.target)
                .args(&args)
                .env(UPGRADE_ENV, "1")
                .spawn()
                .map(|_| ())
        })?;
        drop(lock);
        std::process::exit(0)
    }
}

/// The environment variable that the swap sets for the new program. The new program then waits
/// for the run lock, because the old process can still hold it for a moment.
pub const UPGRADE_ENV: &str = "PERRY_EXECUTOR_UPGRADE";

// ---------------------------------------------------------------------------------------
// The gate: no new exec while an upgrade waits
// ---------------------------------------------------------------------------------------

/// Counts the running execs. Once closed, it admits no new exec. The check and the count are
/// one step, so no exec can start after the idle check of an upgrade.
#[derive(Debug, Default)]
pub struct Gate {
    state: Mutex<GateState>,
}

#[derive(Debug, Default)]
struct GateState {
    active: usize,
    closed: bool,
}

/// A running exec. Dropping it ends the exec for the gate.
#[derive(Debug)]
pub struct Permit {
    gate: Arc<Gate>,
}

impl Drop for Permit {
    fn drop(&mut self) {
        let mut state = self.gate.state.lock().expect("gate");
        state.active = state.active.saturating_sub(1);
    }
}

impl Gate {
    pub fn new() -> Arc<Self> {
        Arc::new(Self::default())
    }

    /// Start an exec. It gives `None` while the gate is closed.
    pub fn enter(self: &Arc<Self>) -> Option<Permit> {
        let mut state = self.state.lock().expect("gate");
        if state.closed {
            return None;
        }
        state.active += 1;
        Some(Permit {
            gate: Arc::clone(self),
        })
    }

    pub fn close(&self) {
        self.state.lock().expect("gate").closed = true;
    }

    pub fn reopen(&self) {
        self.state.lock().expect("gate").closed = false;
    }

    pub fn active(&self) -> usize {
        self.state.lock().expect("gate").active
    }

    /// Wait until no exec runs. Call it after [`Gate::close`].
    pub async fn idle(&self) {
        while self.active() > 0 {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }
}

/// Is `request` for this program?
fn request_fits(request: &Request, self_exe: &Path) -> std::result::Result<(), String> {
    let same = |a: &Path, b: &Path| match (a.canonicalize(), b.canonicalize()) {
        (Ok(a), Ok(b)) => a == b,
        _ => a == b,
    };
    if !same(&request.target, self_exe) {
        return Err(format!(
            "the request is for {}, but this executor is {}",
            request.target.display(),
            self_exe.display()
        ));
    }
    if !request.staged.is_file() {
        return Err(format!(
            "the new program {} is gone",
            request.staged.display()
        ));
    }
    Ok(())
}

/// Wait for an upgrade request, close the gate, and wait until the execs end. It returns the
/// request when the swap can start. A request for another program, or without its file, is
/// deleted with a warning.
pub async fn wait_for_request(root: &Path, self_exe: &Path, gate: &Gate) -> Request {
    loop {
        if let Some(request) = read_request(root) {
            match request_fits(&request, self_exe) {
                Ok(()) => {
                    tracing::info!(
                        "upgrade to {} requested: waiting for {} exec(s)",
                        request.version,
                        gate.active()
                    );
                    gate.close();
                    gate.idle().await;
                    tokio::time::sleep(FLUSH_GRACE).await;
                    gate.idle().await;
                    return request;
                }
                Err(why) => {
                    tracing::warn!("ignoring an upgrade request: {why}");
                    clear_request(root);
                }
            }
        }
        tokio::time::sleep(POLL_INTERVAL).await;
    }
}

// ---------------------------------------------------------------------------------------
// The command
// ---------------------------------------------------------------------------------------

/// Where the new program comes from.
pub enum Source {
    Binary(PathBuf),
    Release {
        version: String,
        base_url: String,
        target: String,
    },
}

/// The `upgrade` command. `explicit_target` is the installed program, when the user names it.
pub async fn upgrade(
    root: &Path,
    explicit_target: Option<&Path>,
    source: Source,
) -> Result<Outcome> {
    std::fs::create_dir_all(root)?;
    // One upgrade at a time: two upgrades must not share the request or the staged files.
    let _one_at_a_time = UpgradeLock::acquire(root)?;
    // Hold the lock until the end: no executor can start in the middle of an offline swap.
    let mut lock = RunLock::try_acquire(root)?;
    let target = match (explicit_target, lock.is_some()) {
        (Some(t), _) => t.to_path_buf(),
        // A running executor says which program it is.
        (None, false) => recorded_exe(root).ok_or_else(|| {
            Error::Upgrade(
                "an executor runs, but it does not tell its program. Use --target.".into(),
            )
        })?,
        (None, true) => std::env::current_exe()?,
    };

    let scratch = root
        .join("tmp")
        .join(format!("upgrade-{}", std::process::id()));
    let _clean = CleanDir(scratch.clone());
    let binary = match source {
        Source::Binary(path) => path,
        Source::Release {
            version,
            base_url,
            target: release_target,
        } => {
            let _ = std::fs::remove_dir_all(&scratch);
            std::fs::create_dir_all(&scratch)?;
            let client = crate::release::client()?;
            crate::release::download(&base_url, &version, &release_target, &scratch, &client)
                .await?
        }
    };
    let (staged, version) = stage(&binary, &target)?;

    // The executor can have stopped while we downloaded and staged. Then nobody would read a
    // request, so look again.
    if lock.is_none() {
        lock = RunLock::try_acquire(root)?;
    }
    if lock.is_some() {
        if let Err(e) = install_staged(&target, &staged) {
            let _ = std::fs::remove_file(&staged);
            return Err(e);
        }
        return Ok(Outcome::Swapped { version });
    }
    let request = Request {
        staged: staged.clone(),
        target,
        version: version.clone(),
    };
    // A request that waits is replaced. Its staged program is not needed any more.
    let previous = read_request(root);
    if let Err(e) = write_request(root, &request) {
        let _ = std::fs::remove_file(&staged);
        return Err(e);
    }
    if let Some(old) = previous
        && old.staged != staged
    {
        let _ = std::fs::remove_file(&old.staged);
    }
    Ok(Outcome::Requested { version })
}

/// The lock of the `upgrade` command. It waits for another `upgrade`.
struct UpgradeLock {
    _file: std::fs::File,
}

impl UpgradeLock {
    fn acquire(root: &Path) -> Result<Self> {
        let file = std::fs::OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .open(root.join("upgrade.lock"))?;
        file.lock()?;
        Ok(Self { _file: file })
    }
}

/// A directory that is removed when the value is dropped.
struct CleanDir(PathBuf);

impl Drop for CleanDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
    fn script(dir: &Path, name: &str, body: &str) -> PathBuf {
        use std::os::unix::fs::PermissionsExt;
        let path = dir.join(name);
        std::fs::write(&path, format!("#!/bin/sh\n{body}\n")).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        path
    }

    #[test]
    fn staged_and_old_names() {
        assert_eq!(
            staged_path(Path::new("/b/perry-executor"), "7"),
            Path::new("/b/perry-executor.new-7")
        );
        assert_eq!(
            staged_path(Path::new("C:/b/perry-executor.exe"), "7"),
            Path::new("C:/b/perry-executor.new-7.exe")
        );
        assert_eq!(
            old_path(Path::new("C:/b/perry-executor.exe")),
            Path::new("C:/b/perry-executor.exe.old")
        );
        assert_eq!(
            old_path(Path::new("/b/perry-executor")),
            Path::new("/b/perry-executor.old")
        );
    }

    #[test]
    fn version_lines() {
        assert_eq!(
            parse_version_line("perry-executor 0.0.2\n").as_deref(),
            Some("0.0.2")
        );
        assert_eq!(parse_version_line("perry-server 0.0.2"), None);
        assert_eq!(parse_version_line("perry-executor "), None);
        assert_eq!(parse_version_line(""), None);
    }

    #[cfg(unix)]
    #[test]
    fn a_good_program_is_staged_and_a_bad_one_leaves_nothing() {
        let tmp = tempfile::tempdir().unwrap();
        let target = tmp.path().join("perry-executor");
        std::fs::write(&target, "old").unwrap();

        let good = script(tmp.path(), "good", "echo perry-executor 9.9.9");
        let (staged, version) = stage(&good, &target).unwrap();
        assert_eq!(version, "9.9.9");
        assert_eq!(staged_files(&target), std::slice::from_ref(&staged));
        assert!(staged.is_file());
        assert_eq!(std::fs::read_to_string(&target).unwrap(), "old");

        let cases = [
            ("exits_1", "echo perry-executor 1.0.0; exit 1"),
            ("wrong_name", "echo something else 1.0.0"),
            ("silent", "true"),
        ];
        for (name, body) in cases {
            let bad = script(tmp.path(), name, body);
            let err = stage(&bad, &target).unwrap_err();
            assert!(matches!(err, Error::Upgrade(_)), "{name}: {err}");
            assert_eq!(
                staged_files(&target),
                std::slice::from_ref(&staged),
                "{name}: only the good staged file stays"
            );
            assert_eq!(std::fs::read_to_string(&target).unwrap(), "old");
        }
        // A file that is not a program, and a missing file.
        let text = tmp.path().join("text");
        std::fs::write(&text, "not a program").unwrap();
        assert!(stage(&text, &target).is_err());
        assert!(stage(&tmp.path().join("missing"), &target).is_err());
        assert_eq!(staged_files(&target), [staged]);
    }

    #[test]
    fn the_request_round_trips_and_is_replaced() {
        let tmp = tempfile::tempdir().unwrap();
        assert_eq!(read_request(tmp.path()), None);
        let a = Request {
            staged: "/x/new".into(),
            target: "/x/bin".into(),
            version: "1".into(),
        };
        write_request(tmp.path(), &a).unwrap();
        assert_eq!(read_request(tmp.path()), Some(a));
        let b = Request {
            version: "2".into(),
            staged: "/x/new".into(),
            target: "/x/bin".into(),
        };
        write_request(tmp.path(), &b).unwrap();
        assert_eq!(read_request(tmp.path()), Some(b));
        std::fs::write(request_path(tmp.path()), "{ broken").unwrap();
        assert_eq!(
            read_request(tmp.path()),
            None,
            "a broken file is no request"
        );
        clear_request(tmp.path());
        assert!(!request_path(tmp.path()).exists());
        record_exe(tmp.path(), Path::new("/x/bin")).unwrap();
        assert_eq!(recorded_exe(tmp.path()), Some(PathBuf::from("/x/bin")));
    }

    fn files(dir: &Path) -> (PathBuf, PathBuf) {
        let target = dir.join("perry-executor.exe");
        let staged = staged_path(&target, "t");
        std::fs::write(&target, "old").unwrap();
        std::fs::write(&staged, "new").unwrap();
        (target, staged)
    }

    #[test]
    fn the_windows_steps_rename_in_order_and_cleanup_removes_old() {
        let tmp = tempfile::tempdir().unwrap();
        let (target, staged) = files(tmp.path());
        let old = old_path(&target);
        // An `.old` of an earlier upgrade does not block the swap.
        std::fs::write(&old, "older").unwrap();
        let mut seen = Vec::new();
        windows_swap(&target, &staged, || {
            // At the start of the new program the files are already in place.
            seen.push((
                std::fs::read_to_string(&target).unwrap(),
                std::fs::read_to_string(&old).unwrap(),
                staged.exists(),
            ));
            Ok(())
        })
        .unwrap();
        assert_eq!(seen, [("new".to_owned(), "old".to_owned(), false)]);
        cleanup_old(&target);
        assert!(!old.exists(), "the next start deletes .old");
        assert_eq!(std::fs::read_to_string(&target).unwrap(), "new");
    }

    #[test]
    fn the_old_program_comes_back_when_the_new_one_does_not_start() {
        let tmp = tempfile::tempdir().unwrap();
        let (target, staged) = files(tmp.path());
        let err =
            windows_swap(&target, &staged, || Err(std::io::Error::other("no start"))).unwrap_err();
        assert!(err.to_string().contains("old program is back"), "{err}");
        assert_eq!(std::fs::read_to_string(&target).unwrap(), "old");
        assert_eq!(std::fs::read_to_string(&staged).unwrap(), "new");
        assert!(!old_path(&target).exists());
    }

    #[test]
    fn a_failed_move_keeps_the_old_program() {
        let tmp = tempfile::tempdir().unwrap();
        let target = tmp.path().join("perry-executor.exe");
        std::fs::write(&target, "old").unwrap();
        // The staged file is missing, so the second rename fails.
        let staged = staged_path(&target, "t");
        assert!(swap_with_backup(&target, &staged).is_err());
        assert_eq!(std::fs::read_to_string(&target).unwrap(), "old");
        assert!(!old_path(&target).exists());
    }

    #[test]
    fn requests_for_other_programs_or_without_a_file_do_not_fit() {
        let tmp = tempfile::tempdir().unwrap();
        let exe = tmp.path().join("bin");
        let staged = tmp.path().join("bin.new");
        std::fs::write(&exe, "x").unwrap();
        let req = Request {
            staged: staged.clone(),
            target: exe.clone(),
            version: "1".into(),
        };
        assert!(request_fits(&req, &exe).is_err(), "the staged file is gone");
        std::fs::write(&staged, "y").unwrap();
        assert!(request_fits(&req, &exe).is_ok());
        assert!(request_fits(&req, &tmp.path().join("other")).is_err());
    }

    #[tokio::test]
    async fn the_gate_admits_until_closed_and_idle_waits_for_the_permits() {
        let gate = Gate::new();
        let a = gate.enter().unwrap();
        let b = gate.enter().unwrap();
        assert_eq!(gate.active(), 2);
        gate.close();
        assert!(gate.enter().is_none(), "no new exec after close");
        let g = Arc::clone(&gate);
        let waiter = tokio::spawn(async move { g.idle().await });
        drop(a);
        tokio::time::sleep(Duration::from_millis(120)).await;
        assert!(!waiter.is_finished(), "one exec still runs");
        drop(b);
        tokio::time::timeout(Duration::from_secs(5), waiter)
            .await
            .unwrap()
            .unwrap();
        gate.reopen();
        assert!(gate.enter().is_some());
    }

    #[tokio::test]
    async fn the_request_waits_for_the_running_exec() {
        let tmp = tempfile::tempdir().unwrap();
        let exe = tmp.path().join("bin");
        let staged = tmp.path().join("bin.new");
        std::fs::write(&exe, "x").unwrap();
        std::fs::write(&staged, "y").unwrap();
        let gate = Gate::new();
        let permit = gate.enter().unwrap();
        write_request(
            tmp.path(),
            &Request {
                staged,
                target: exe.clone(),
                version: "2".into(),
            },
        )
        .unwrap();
        let root = tmp.path().to_path_buf();
        let g = Arc::clone(&gate);
        let task = tokio::spawn(async move { wait_for_request(&root, &exe, &g).await });
        tokio::time::sleep(Duration::from_millis(1200)).await;
        assert!(!task.is_finished(), "an exec runs");
        assert!(gate.enter().is_none(), "the gate is closed while it waits");
        drop(permit);
        let request = tokio::time::timeout(Duration::from_secs(10), task)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(request.version, "2");
    }
}
