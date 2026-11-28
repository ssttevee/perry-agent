use std::path::Path;

use crate::command::{Git, args, check_ref_arg};
use crate::error::{Error, Result};

/// The state of one worktree.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorktreeStatus {
    /// The checked out branch. `None` if HEAD is detached.
    pub branch: Option<String>,
    /// Commits in HEAD that are not in the base.
    pub ahead: u64,
    /// Commits in the base that are not in HEAD.
    pub behind: u64,
    /// Count of paths with staged, unstaged or untracked changes.
    pub changed_files: usize,
    /// True if `changed_files` is not zero.
    pub dirty: bool,
}

impl Git {
    /// Read the status of `worktree` against `base`.
    pub async fn worktree_status(&self, worktree: &Path, base: &str) -> Result<WorktreeStatus> {
        check_ref_arg(base, "base")?;
        let cwd = Some(worktree);

        let head = self
            .output(cwd, args!["symbolic-ref", "--short", "-q", "HEAD"])
            .await?;
        // Exit code 1 means a detached HEAD.
        let branch = match head.status.code() {
            Some(0) => Some(String::from_utf8_lossy(&head.stdout).trim().to_owned()),
            Some(1) => None,
            _ => return Err(crate::command::command_error(args!["symbolic-ref"], &head)),
        };

        let range = format!("{base}...HEAD");
        let counts = self
            .run_text(
                cwd,
                args!["rev-list", "--left-right", "--count", range, "--"],
            )
            .await?;
        let (behind, ahead) = parse_counts(&counts)?;

        let porcelain = self
            .run(
                cwd,
                args!["status", "--porcelain=v1", "-z", "--untracked-files=all"],
            )
            .await?;
        let changed_files = count_changed(&porcelain);

        Ok(WorktreeStatus {
            branch,
            ahead,
            behind,
            changed_files,
            dirty: changed_files > 0,
        })
    }
}

/// Parse the `<left>\t<right>` output of `rev-list --left-right --count`.
fn parse_counts(text: &str) -> Result<(u64, u64)> {
    let mut parts = text.split_whitespace();
    let (Some(left), Some(right), None) = (parts.next(), parts.next(), parts.next()) else {
        return Err(Error::Parse(format!("rev-list counts: {text:?}")));
    };
    let num = |s: &str| {
        s.parse::<u64>()
            .map_err(|_| Error::Parse(format!("rev-list counts: {text:?}")))
    };
    Ok((num(left)?, num(right)?))
}

/// Count entries of `git status --porcelain=v1 -z`.
///
/// A rename or copy entry has a second path record. Count it once.
fn count_changed(out: &[u8]) -> usize {
    let mut count = 0;
    let mut records = out.split(|b| *b == 0).filter(|r| !r.is_empty());
    while let Some(rec) = records.next() {
        if rec.len() < 3 {
            continue;
        }
        count += 1;
        if matches!(rec[0], b'R' | b'C') || matches!(rec[1], b'R' | b'C') {
            records.next();
        }
    }
    count
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn counts_parse() {
        assert_eq!(parse_counts("2\t3\n").unwrap(), (2, 3));
        assert!(parse_counts("x").is_err());
    }

    #[test]
    fn changed_counts_rename_once() {
        let out = b"R  new\0old\0 M file\0?? other\0";
        assert_eq!(count_changed(out), 3);
        assert_eq!(count_changed(b""), 0);
    }
}
