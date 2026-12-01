// The build id of a Perry binary. `crates/perry-server/build.rs` and
// `crates/perry-runner/build.rs` include this file. Each one has its own copy of the code,
// so no build-time crate is needed.
//
// The id is `<version>+<git sha>`, with `.dirty` when the checkout has changes. The
// variable `PERRY_BUILD_ID` overrides it. The Docker builds set it, because `.git` is not
// in the build context. Without git, the sha is `unknown`.
//
// A build script cannot see each changed file. The script watches the git state and the
// source directories, and it asks git about the changes in `DIRTY_PATHS` only.

use std::path::{Path, PathBuf};
use std::process::Command;

/// The paths that the dirty flag looks at. The script also watches them.
const DIRTY_PATHS: [&str; 4] = ["crates", "build", "Cargo.toml", "Cargo.lock"];

fn git(root: &Path, args: &[&str]) -> Option<String> {
    let out = Command::new("git")
        .arg("-C")
        .arg(root)
        .args(args)
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    Some(String::from_utf8_lossy(&out.stdout).trim().to_owned())
}

fn git_path(root: &Path, name: &str) -> Option<PathBuf> {
    let p = PathBuf::from(git(root, &["rev-parse", "--git-path", name])?);
    Some(if p.is_absolute() { p } else { root.join(p) })
}

/// Print the `cargo:rerun-if-*` lines and the `cargo:rustc-env` line `PERRY_BUILD_ID`.
fn emit_build_id(root: &Path, version: &str) {
    println!("cargo:rerun-if-env-changed=PERRY_BUILD_ID");
    if let Ok(id) = std::env::var("PERRY_BUILD_ID") {
        let id = id.trim();
        if !id.is_empty() {
            println!("cargo:rustc-env=PERRY_BUILD_ID={id}");
            return;
        }
    }
    let inside = git(root, &["rev-parse", "--is-inside-work-tree"]).as_deref() == Some("true");
    let id = if inside {
        // Watch the commit and the index, also in a linked worktree.
        for name in ["HEAD", "index", "packed-refs"] {
            if let Some(p) = git_path(root, name) {
                println!("cargo:rerun-if-changed={}", p.display());
            }
        }
        if let Some(r) = git(root, &["symbolic-ref", "-q", "HEAD"]).and_then(|r| git_path(root, &r)) {
            println!("cargo:rerun-if-changed={}", r.display());
        }
        for p in DIRTY_PATHS {
            println!("cargo:rerun-if-changed={}", root.join(p).display());
        }
        let sha = git(root, &["rev-parse", "--short=12", "HEAD"]).unwrap_or_else(|| "unknown".into());
        let mut args = vec!["status", "--porcelain", "--untracked-files=normal", "--"];
        args.extend(DIRTY_PATHS);
        let dirty = git(root, &args).is_some_and(|s| !s.is_empty());
        format!("{version}+{sha}{}", if dirty { ".dirty" } else { "" })
    } else {
        format!("{version}+unknown")
    };
    println!("cargo:rustc-env=PERRY_BUILD_ID={id}");
}
