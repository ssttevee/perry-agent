//! `sync_dotfiles`: write the dotfiles of the workspace into `$HOME` (design-v11 section 4).
//!
//! The server sends the full effective set. The runner checks it again (it is a separate trust
//! boundary), and then makes `$HOME` match it, with these rules:
//!
//! - **Perry touches only its own files.** A manifest (`<ws root>/.perry/dotfiles.json`) lists
//!   the files that Perry wrote, with the SHA-256 of the content. A file that the manifest does
//!   not list is never replaced and never removed. A file that exists, is not in the manifest
//!   and has other content is reported as an error and left as it is. A file with the same
//!   content is adopted.
//! - **Removal.** A file in the manifest that the set does not have is removed, but only when
//!   its content is still the content that Perry wrote. A file that someone changed stays. The
//!   folders stay.
//! - **No change when nothing changed.** A file whose last written content is the wanted content
//!   is not written again, so a change of the agent in a file stays until the entry changes.
//! - **Paths.** Each parent folder is checked one part at a time: a symbolic link or a file in
//!   the way is an error, and a missing folder is made (`.ssh` gets mode 0700). The target is
//!   never a symbolic link or a folder. The file is written to a temporary file next to the
//!   target (`create_new`, so no link is followed) and renamed over it.
//! - **Modes** (Unix): 0600 for the files under `.ssh/`, 0644 for the others.
//! - **Crash safety.** The runner saves the manifest with the new hash as `pending` before it
//!   writes a file, and saves it again after all writes. A crash between the write and the
//!   second save leaves a file that the manifest still lists, so the next run owns it.
//! - **`.ssh/known_hosts`.** When the set has this file and the image has a default file, the
//!   result is the default, then the dotfile. Without the default, the result is the dotfile.
//!   Without the dotfile, Perry does not write the file (the default is for the image).
//!
//! The race between the check of a parent folder and the write is not closed: a process in the
//! container that races with the runner has the rights of the user of the runner anyway.

use std::collections::BTreeMap;
use std::io::Write;
use std::path::{Path, PathBuf};

use perry_protocol::dotfiles::{self as rules, DotfileEntry};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use super::OpError;

/// The manifest, relative to the workspace root.
pub const MANIFEST: &str = ".perry/dotfiles.json";
const MANIFEST_VERSION: u32 = 1;

fn failed(message: impl Into<String>) -> OpError {
    OpError::new("dotfiles_failed", message)
}

fn invalid(message: impl Into<String>) -> OpError {
    OpError::new("invalid_input", message)
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct Manifest {
    version: u32,
    files: BTreeMap<String, Entry>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
struct Entry {
    /// The SHA-256 of the content that the last completed write left.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    written: Option<String>,
    /// The SHA-256 of a write that started and may not have finished.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pending: Option<String>,
}

impl Entry {
    fn owns(&self, hash: &str) -> bool {
        self.written.as_deref() == Some(hash) || self.pending.as_deref() == Some(hash)
    }
}

fn sha256(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

fn load_manifest(ws_root: &Path) -> Manifest {
    let path = ws_root.join(MANIFEST);
    let bytes = match std::fs::read(&path) {
        Ok(b) => b,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Manifest::default(),
        Err(e) => {
            tracing::warn!(error = %e, "cannot read the dotfile manifest; no file is owned");
            return Manifest::default();
        }
    };
    match serde_json::from_slice::<Manifest>(&bytes) {
        Ok(m) if m.version == MANIFEST_VERSION => m,
        _ => {
            // Nothing is removed and nothing existing is replaced without a manifest.
            tracing::warn!("the dotfile manifest is not valid; no file is owned");
            Manifest::default()
        }
    }
}

fn save_manifest(ws_root: &Path, manifest: &Manifest) -> Result<(), OpError> {
    let path = ws_root.join(MANIFEST);
    let mut bytes = serde_json::to_vec_pretty(manifest).expect("a manifest always serializes");
    bytes.push(b'\n');
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|e| failed(format!("cannot make the manifest folder: {e}")))?;
    }
    write_atomic(&path, &bytes, 0o600)
        .map_err(|e| failed(format!("cannot save the dotfile manifest: {e}")))
}

/// Write a file with a temporary file next to it and a rename. The temporary file name ends with
/// `.perry-tmp`, which no dotfile path can have. `mode` is for Unix.
fn write_atomic(path: &Path, bytes: &[u8], mode: u32) -> std::io::Result<()> {
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let tmp = path.with_file_name(format!(".{name}.perry-tmp"));
    // An old temporary file of a crash. It is a file of Perry (the name ends with .perry-tmp).
    let _ = std::fs::remove_file(&tmp);
    let result = (|| {
        let mut opts = std::fs::OpenOptions::new();
        opts.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(mode);
        }
        let mut f = opts.open(&tmp)?;
        #[cfg(unix)]
        {
            // The umask can remove bits at the open. Set the mode itself.
            use std::os::unix::fs::PermissionsExt;
            f.set_permissions(std::fs::Permissions::from_mode(mode))?;
        }
        #[cfg(not(unix))]
        let _ = mode;
        f.write_all(bytes)?;
        f.sync_all()?;
        drop(f);
        std::fs::rename(&tmp, path)
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    result
}

/// Make the folders of `rel` below `home`, one part at a time. A part that is a symbolic link
/// or not a folder is an error. Returns the path of the file.
fn prepare_path(home: &Path, rel: &str) -> Result<PathBuf, String> {
    let parts: Vec<&str> = rel.split('/').collect();
    let (name, folders) = parts.split_last().ok_or("the path is empty")?;
    let mut cur = home.to_path_buf();
    for (i, part) in folders.iter().enumerate() {
        cur.push(part);
        match std::fs::symlink_metadata(&cur) {
            Ok(m) if m.is_dir() => {}
            Ok(m) if m.file_type().is_symlink() => {
                return Err(format!("`{part}` is a symbolic link"));
            }
            Ok(_) => return Err(format!("`{part}` is not a folder")),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                std::fs::create_dir(&cur).map_err(|e| format!("cannot make `{part}`: {e}"))?;
                #[cfg(unix)]
                if i == 0 && part.eq_ignore_ascii_case(".ssh") {
                    use std::os::unix::fs::PermissionsExt;
                    std::fs::set_permissions(&cur, std::fs::Permissions::from_mode(0o700))
                        .map_err(|e| format!("cannot set the mode of `{part}`: {e}"))?;
                }
                #[cfg(not(unix))]
                let _ = i;
            }
            Err(e) => return Err(format!("cannot check `{part}`: {e}")),
        }
    }
    cur.push(name);
    Ok(cur)
}

/// The path of a file below `home`, only when every part exists as a real folder. For removal:
/// it makes nothing.
fn existing_path(home: &Path, rel: &str) -> Option<PathBuf> {
    let mut cur = home.to_path_buf();
    let parts: Vec<&str> = rel.split('/').collect();
    let (name, folders) = parts.split_last()?;
    for part in folders {
        cur.push(part);
        if !std::fs::symlink_metadata(&cur).ok()?.is_dir() {
            return None;
        }
    }
    cur.push(name);
    Some(cur)
}

fn mode_of(rel: &str) -> u32 {
    if rules::is_private_path(rel) {
        0o600
    } else {
        0o644
    }
}

/// The bytes to write for an entry. `.ssh/known_hosts` has the default file in front.
fn wanted_bytes(entry: &DotfileEntry, known_hosts_default: Option<&Path>) -> Vec<u8> {
    let mut out = Vec::new();
    if entry.path.eq_ignore_ascii_case(rules::KNOWN_HOSTS)
        && let Some(default) = known_hosts_default
    {
        match std::fs::read(default) {
            Ok(bytes) => {
                out = bytes;
                if !out.is_empty() && !out.ends_with(b"\n") {
                    out.push(b'\n');
                }
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => tracing::warn!(error = %e, "cannot read the default known_hosts"),
        }
    }
    out.extend_from_slice(entry.content.as_bytes());
    out
}

enum Plan {
    Skip,
    Write,
    Refuse(String),
}

/// Decide what to do with one wanted file. `hash` is the hash of the wanted bytes.
fn plan_one(home: &Path, rel: &str, hash: &str, entry: Option<&Entry>) -> Plan {
    let Some(target) = existing_path(home, rel) else {
        // A parent is missing (made at the write) or in the way (found at the write).
        return Plan::Write;
    };
    match std::fs::symlink_metadata(&target) {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Plan::Write,
        Err(e) => Plan::Refuse(format!("cannot check the file: {e}")),
        Ok(m) if m.file_type().is_symlink() => {
            Plan::Refuse("the file is a symbolic link".to_owned())
        }
        Ok(m) if !m.is_file() => Plan::Refuse("the file is not a regular file".to_owned()),
        Ok(_) => {
            if entry.is_some_and(|e| e.written.as_deref() == Some(hash) && e.pending.is_none()) {
                return Plan::Skip;
            }
            // A file of Perry is replaced. Another file is replaced only when it is the same.
            if entry.is_some() {
                return Plan::Write;
            }
            match std::fs::read(&target) {
                Ok(bytes) if sha256(&bytes) == hash => Plan::Write,
                Ok(_) => Plan::Refuse("the file exists and Perry did not write it".to_owned()),
                Err(e) => Plan::Refuse(format!("cannot read the file: {e}")),
            }
        }
    }
}

/// Make `home` match `files`. See the module text. `ws_root` has the manifest.
/// `known_hosts_default` is the default file of the image, when it exists.
pub fn sync(
    home: &Path,
    ws_root: &Path,
    known_hosts_default: Option<&Path>,
    files: Vec<DotfileEntry>,
) -> Result<(), OpError> {
    // The checks come first. A set that breaks a rule changes nothing.
    for f in &files {
        rules::check_path(&f.path).map_err(|e| invalid(format!("`{}`: {e}", f.path)))?;
        rules::check_content(&f.content).map_err(|e| invalid(format!("`{}`: {e}", f.path)))?;
    }
    rules::check_set(files.iter().map(|f| f.path.as_str())).map_err(invalid)?;

    std::fs::create_dir_all(home)
        .map_err(|e| failed(format!("cannot make the home folder: {e}")))?;
    let mut manifest = load_manifest(ws_root);
    manifest.version = MANIFEST_VERSION;
    let mut problems: Vec<String> = Vec::new();

    // What is wanted, by path (the manifest uses the spelling of the server).
    let wanted: Vec<(DotfileEntry, Vec<u8>, String)> = files
        .into_iter()
        .map(|f| {
            let bytes = wanted_bytes(&f, known_hosts_default);
            let hash = sha256(&bytes);
            (f, bytes, hash)
        })
        .collect();
    let wanted_keys: std::collections::BTreeSet<String> = wanted
        .iter()
        .map(|(f, _, _)| f.path.to_ascii_lowercase())
        .collect();

    // Phase 1: the plan, and the manifest with the pending hashes.
    let mut plans = Vec::new();
    for (f, _, hash) in &wanted {
        let plan = plan_one(home, &f.path, hash, manifest.files.get(&f.path));
        if matches!(plan, Plan::Write) {
            manifest.files.entry(f.path.clone()).or_default().pending = Some(hash.clone());
        }
        plans.push(plan);
    }
    save_manifest(ws_root, &manifest)?;

    // Phase 2: remove the files that the set no longer has.
    let removed: Vec<String> = manifest
        .files
        .keys()
        .filter(|p| !wanted_keys.contains(&p.to_ascii_lowercase()))
        .cloned()
        .collect();
    for rel in removed {
        let entry = manifest.files.get(&rel).cloned().unwrap_or_default();
        if rules::check_path(&rel).is_err() {
            // A manifest that the runner cannot trust is not followed.
            tracing::warn!("the dotfile manifest has a path that is not valid; dropping it");
            manifest.files.remove(&rel);
            continue;
        }
        let Some(target) = existing_path(home, &rel) else {
            manifest.files.remove(&rel);
            continue;
        };
        match std::fs::symlink_metadata(&target) {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                manifest.files.remove(&rel);
            }
            Ok(m) if m.is_file() && !m.file_type().is_symlink() => match std::fs::read(&target) {
                Ok(bytes) if entry.owns(&sha256(&bytes)) => match std::fs::remove_file(&target) {
                    Ok(()) => {
                        manifest.files.remove(&rel);
                    }
                    Err(e) => problems.push(format!("`{rel}`: cannot remove the file: {e}")),
                },
                Ok(_) => {
                    tracing::warn!(path = %rel, "a dotfile was changed after Perry wrote it; leaving it");
                    manifest.files.remove(&rel);
                }
                Err(e) => problems.push(format!("`{rel}`: cannot read the file: {e}")),
            },
            // A link, a folder or an error: not a file of Perry.
            _ => {
                tracing::warn!(path = %rel, "a dotfile path is not a regular file any more; leaving it");
                manifest.files.remove(&rel);
            }
        }
    }

    // Phase 3: write.
    for ((f, bytes, hash), plan) in wanted.iter().zip(plans) {
        match plan {
            Plan::Skip => {}
            Plan::Refuse(reason) => problems.push(format!("`{}`: {reason}", f.path)),
            Plan::Write => {
                let result = prepare_path(home, &f.path).and_then(|target| {
                    // The target can have changed since the plan.
                    match std::fs::symlink_metadata(&target) {
                        Ok(m) if m.file_type().is_symlink() || !m.is_file() => {
                            Err("the file is not a regular file".to_owned())
                        }
                        _ => write_atomic(&target, bytes, mode_of(&f.path))
                            .map_err(|e| format!("cannot write the file: {e}")),
                    }
                });
                match result {
                    Ok(()) => {
                        let entry = manifest.files.entry(f.path.clone()).or_default();
                        entry.written = Some(hash.clone());
                        entry.pending = None;
                    }
                    Err(reason) => {
                        problems.push(format!("`{}`: {reason}", f.path));
                        // A file that Perry never wrote has no entry.
                        if let Some(e) = manifest.files.get_mut(&f.path) {
                            e.pending = None;
                            if e.written.is_none() {
                                manifest.files.remove(&f.path);
                            }
                        }
                    }
                }
            }
        }
    }
    save_manifest(ws_root, &manifest)?;
    if problems.is_empty() {
        Ok(())
    } else {
        Err(failed(format!(
            "{} dotfile problem(s): {}",
            problems.len(),
            problems.join("; ")
        )))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Env {
        _dir: tempfile::TempDir,
        home: PathBuf,
        root: PathBuf,
    }

    fn env() -> Env {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().join("home");
        let root = dir.path().join("ws");
        std::fs::create_dir_all(&home).unwrap();
        std::fs::create_dir_all(&root).unwrap();
        Env {
            _dir: dir,
            home,
            root,
        }
    }

    fn f(path: &str, content: &str) -> DotfileEntry {
        DotfileEntry {
            path: path.into(),
            content: content.into(),
        }
    }

    impl Env {
        fn sync(&self, files: Vec<DotfileEntry>) -> Result<(), OpError> {
            sync(&self.home, &self.root, None, files)
        }
        fn read(&self, rel: &str) -> String {
            std::fs::read_to_string(self.home.join(rel)).unwrap()
        }
        fn exists(&self, rel: &str) -> bool {
            std::fs::symlink_metadata(self.home.join(rel)).is_ok()
        }
    }

    #[test]
    fn it_writes_the_files_and_makes_the_folders() {
        let e = env();
        e.sync(vec![
            f(".gitconfig", "[user]\n"),
            f(".config/x/y.toml", "a=1"),
        ])
        .unwrap();
        assert_eq!(e.read(".gitconfig"), "[user]\n");
        assert_eq!(e.read(".config/x/y.toml"), "a=1");
        // An empty file is a file.
        e.sync(vec![f(".gitconfig", "[user]\n"), f(".empty", "")])
            .unwrap();
        assert!(e.exists(".empty") && e.read(".empty").is_empty());
    }

    #[cfg(unix)]
    #[test]
    fn the_modes_are_0600_under_ssh_and_0644_elsewhere() {
        use std::os::unix::fs::PermissionsExt;
        let e = env();
        e.sync(vec![f(".ssh/config", "Host x"), f(".npmrc", "a")])
            .unwrap();
        let mode = |p: &str| {
            std::fs::metadata(e.home.join(p))
                .unwrap()
                .permissions()
                .mode()
                & 0o777
        };
        assert_eq!(mode(".ssh/config"), 0o600);
        assert_eq!(mode(".npmrc"), 0o644);
        assert_eq!(mode(".ssh"), 0o700);
    }

    #[test]
    fn a_removed_entry_removes_the_file_of_perry_only() {
        let e = env();
        std::fs::write(e.home.join(".bashrc"), "mine").unwrap();
        e.sync(vec![f(".a", "1"), f(".b", "2")]).unwrap();
        e.sync(vec![f(".a", "1")]).unwrap();
        assert!(e.exists(".a") && !e.exists(".b"));
        // The file that Perry did not write stays, also with an empty set.
        e.sync(vec![]).unwrap();
        assert!(!e.exists(".a"));
        assert_eq!(e.read(".bashrc"), "mine");
    }

    #[test]
    fn a_file_that_perry_did_not_write_is_not_replaced() {
        let e = env();
        std::fs::write(e.home.join(".gitconfig"), "mine").unwrap();
        let err = e
            .sync(vec![f(".gitconfig", "x"), f(".other", "y")])
            .unwrap_err();
        assert_eq!(err.code, "dotfiles_failed");
        assert!(err.message.contains(".gitconfig"));
        assert_eq!(e.read(".gitconfig"), "mine");
        // The other files are written.
        assert_eq!(e.read(".other"), "y");
        // The same content is adopted.
        std::fs::write(e.home.join(".same"), "z").unwrap();
        e.sync(vec![f(".same", "z"), f(".other", "y")]).unwrap();
        // The file that was in the way is gone: Perry writes it now.
        std::fs::remove_file(e.home.join(".gitconfig")).unwrap();
        e.sync(vec![
            f(".same", "z"),
            f(".other", "y"),
            f(".gitconfig", "x"),
        ])
        .unwrap();
        assert_eq!(e.read(".gitconfig"), "x");
    }

    #[test]
    fn a_file_that_someone_changed_is_kept_at_the_removal_and_replaced_at_a_new_value() {
        let e = env();
        e.sync(vec![f(".a", "1"), f(".b", "1")]).unwrap();
        std::fs::write(e.home.join(".a"), "agent").unwrap();
        std::fs::write(e.home.join(".b"), "agent").unwrap();
        // The same entries: nothing is written, the change stays.
        e.sync(vec![f(".a", "1"), f(".b", "1")]).unwrap();
        assert_eq!(e.read(".a"), "agent");
        // A new value replaces the file of Perry.
        e.sync(vec![f(".a", "2")]).unwrap();
        assert_eq!(e.read(".a"), "2");
        // `.b` was changed and its entry is gone: it stays.
        assert_eq!(e.read(".b"), "agent");
    }

    #[cfg(unix)]
    #[test]
    fn symbolic_links_are_never_followed() {
        use std::os::unix::fs::symlink;
        let e = env();
        let outside = tempfile::tempdir().unwrap();
        // A folder that is a link.
        symlink(outside.path(), e.home.join(".ssh")).unwrap();
        let err = e.sync(vec![f(".ssh/config", "x")]).unwrap_err();
        assert!(err.message.contains("symbolic link"), "{}", err.message);
        assert!(std::fs::read_dir(outside.path()).unwrap().next().is_none());
        // A file that is a link.
        let target = outside.path().join("t");
        std::fs::write(&target, "keep").unwrap();
        symlink(&target, e.home.join(".link")).unwrap();
        e.sync(vec![f(".link", "x")]).unwrap_err();
        assert_eq!(std::fs::read_to_string(&target).unwrap(), "keep");
        assert!(
            std::fs::symlink_metadata(e.home.join(".link"))
                .unwrap()
                .file_type()
                .is_symlink()
        );
        // A link that Perry's file became is not removed through the link.
        e.sync(vec![f(".c", "1")]).unwrap();
        std::fs::remove_file(e.home.join(".c")).unwrap();
        symlink(&target, e.home.join(".c")).unwrap();
        e.sync(vec![]).unwrap();
        assert_eq!(std::fs::read_to_string(&target).unwrap(), "keep");
    }

    #[test]
    fn a_file_in_the_way_of_a_folder_is_an_error() {
        let e = env();
        std::fs::write(e.home.join(".config"), "file").unwrap();
        let err = e.sync(vec![f(".config/x", "1")]).unwrap_err();
        assert!(err.message.contains("not a folder"));
        assert_eq!(e.read(".config"), "file");
    }

    #[test]
    fn a_set_with_a_bad_path_changes_nothing() {
        let e = env();
        for bad in [
            "../x",
            "/etc/x",
            ".config/gh/hosts.yml",
            ".config/git-credentials",
            ".perry/x",
        ] {
            let err = e.sync(vec![f(".ok", "1"), f(bad, "x")]).unwrap_err();
            assert_eq!(err.code, "invalid_input", "{bad}");
            assert!(!e.exists(".ok"), "{bad}");
        }
        let err = e.sync(vec![f(".a", "1"), f(".a/b", "2")]).unwrap_err();
        assert_eq!(err.code, "invalid_input");
        let many: Vec<_> = (0..=rules::MAX_FILES)
            .map(|i| f(&format!(".f{i}"), ""))
            .collect();
        assert_eq!(e.sync(many).unwrap_err().code, "invalid_input");
        let big = f(".big", &"a".repeat(rules::MAX_FILE_BYTES + 1));
        assert_eq!(e.sync(vec![big]).unwrap_err().code, "invalid_input");
    }

    #[test]
    fn a_manifest_that_is_not_valid_owns_nothing() {
        let e = env();
        e.sync(vec![f(".a", "1")]).unwrap();
        std::fs::write(e.root.join(MANIFEST), "not json").unwrap();
        // The file exists and has other content than the new one: it is not replaced.
        let err = e.sync(vec![f(".a", "2")]).unwrap_err();
        assert!(err.message.contains("did not write"));
        assert_eq!(e.read(".a"), "1");
        // A path in the manifest that breaks the rules is not followed.
        let manifest = serde_json::json!({
            "version": 1,
            "files": {"../outside": {"written": sha256(b"x")}}
        });
        std::fs::write(e.root.join(MANIFEST), manifest.to_string()).unwrap();
        std::fs::write(e.home.join("../outside"), "x").unwrap();
        e.sync(vec![]).unwrap();
        assert!(e.home.join("../outside").exists());
    }

    #[test]
    fn a_crash_between_the_write_and_the_manifest_leaves_the_file_owned() {
        let e = env();
        e.sync(vec![f(".a", "1")]).unwrap();
        // The state after phase 1 of a change to "2": the manifest has the pending hash and the
        // file has the old or the new content.
        let mut manifest = load_manifest(&e.root);
        manifest.files.get_mut(".a").unwrap().pending = Some(sha256(b"2"));
        save_manifest(&e.root, &manifest).unwrap();
        std::fs::write(e.home.join(".a"), "2").unwrap();
        // The next run owns the file: it is replaced by a new value, and removed.
        e.sync(vec![f(".a", "3")]).unwrap();
        assert_eq!(e.read(".a"), "3");
        std::fs::write(e.home.join(".a"), "2").unwrap();
        let mut manifest = load_manifest(&e.root);
        manifest.files.get_mut(".a").unwrap().pending = Some(sha256(b"2"));
        save_manifest(&e.root, &manifest).unwrap();
        e.sync(vec![]).unwrap();
        assert!(!e.exists(".a"));
    }

    #[test]
    fn a_recreated_home_gets_the_files_again() {
        let e = env();
        e.sync(vec![f(".a", "1")]).unwrap();
        std::fs::remove_file(e.home.join(".a")).unwrap();
        e.sync(vec![f(".a", "1")]).unwrap();
        assert_eq!(e.read(".a"), "1");
    }

    #[test]
    fn known_hosts_is_the_default_and_the_dotfile() {
        let e = env();
        let default = e.root.join("default_known_hosts");
        std::fs::write(&default, "github.com ssh-ed25519 AAAA").unwrap();
        sync(
            &e.home,
            &e.root,
            Some(&default),
            vec![f(".ssh/known_hosts", "my.host ssh-ed25519 BBBB\n")],
        )
        .unwrap();
        assert_eq!(
            e.read(".ssh/known_hosts"),
            "github.com ssh-ed25519 AAAA\nmy.host ssh-ed25519 BBBB\n"
        );
        // No default file: only the dotfile.
        let e2 = env();
        sync(
            &e2.home,
            &e2.root,
            Some(&e2.root.join("missing")),
            vec![f(".ssh/known_hosts", "x\n")],
        )
        .unwrap();
        assert_eq!(e2.read(".ssh/known_hosts"), "x\n");
        // No dotfile: Perry writes nothing (the default belongs to the image).
        let e3 = env();
        sync(&e3.home, &e3.root, Some(&default), vec![]).unwrap();
        assert!(!e3.exists(".ssh/known_hosts"));
    }

    #[test]
    fn the_manifest_has_hashes_and_no_content() {
        let e = env();
        e.sync(vec![f(".npmrc", "//registry:_authToken=secret-token")])
            .unwrap();
        let text = std::fs::read_to_string(e.root.join(MANIFEST)).unwrap();
        assert!(!text.contains("secret-token"));
        assert!(text.contains(&sha256(b"//registry:_authToken=secret-token")));
    }
}
