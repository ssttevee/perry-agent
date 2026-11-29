//! The changed files of a worktree and the diff of one file (design-v2 section 8.2).
//!
//! All commands run in the given directory, so they work in a linked worktree. The
//! functions use argument arrays and `--literal-pathspecs`, so a file name is never read as
//! an option or as a pathspec pattern.

use std::collections::HashMap;
use std::path::Path;

use crate::command::{Git, args};
use crate::error::{Error, Result};

/// The kind of change of a file against `HEAD`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChangeStatus {
    Added,
    Modified,
    Deleted,
    Renamed,
    Untracked,
}

/// One changed file. Staged and unstaged changes are combined.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Change {
    pub path: String,
    pub status: ChangeStatus,
    /// The old path of a renamed file.
    pub old_path: Option<String>,
    /// Lines added. `None` for a binary file or a file that is too large to count.
    pub additions: Option<u32>,
    pub deletions: Option<u32>,
    pub binary: bool,
}

/// A diff text and a flag that tells if it was cut.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiffText {
    pub diff: String,
    pub truncated: bool,
}

/// The maximum size of a file for which the line count of an untracked file is made.
const COUNT_LIMIT: u64 = 1024 * 1024;

impl Git {
    /// The revision to compare with: `HEAD`, or the empty tree when `HEAD` has no commit.
    async fn compare_base(&self, cwd: &Path) -> Result<String> {
        let out = self
            .output(
                Some(cwd),
                args!["rev-parse", "--verify", "-q", "HEAD^{commit}"],
            )
            .await?;
        if out.status.success() {
            return Ok("HEAD".to_owned());
        }
        self.run_text(Some(cwd), args!["hash-object", "-t", "tree", "/dev/null"])
            .await
    }

    /// The files with staged or unstaged changes against `HEAD`, and the untracked files.
    pub async fn changes(&self, cwd: &Path) -> Result<Vec<Change>> {
        let status = self
            .run(
                Some(cwd),
                args![
                    "--literal-pathspecs",
                    "status",
                    "--porcelain=v2",
                    "-z",
                    "--untracked-files=all"
                ],
            )
            .await?;
        let mut changes = parse_status(&status)?;
        // Status paths are relative to the repository root. Keep only the files under `cwd`
        // and make the paths relative to `cwd`.
        let prefix = self
            .run_text(Some(cwd), args!["rev-parse", "--show-prefix"])
            .await?;
        if !prefix.is_empty() {
            changes.retain_mut(|c| {
                let Some(rest) = c.path.strip_prefix(&prefix) else {
                    return false;
                };
                c.path = rest.to_owned();
                if let Some(old) = &c.old_path {
                    c.old_path = Some(old.strip_prefix(&prefix).unwrap_or(old).to_owned());
                }
                true
            });
        }
        let base = self.compare_base(cwd).await?;
        let numstat = self
            .run(
                Some(cwd),
                args![
                    "--literal-pathspecs",
                    "diff",
                    base,
                    "--numstat",
                    "-z",
                    "--find-renames",
                    "--relative",
                    "--no-ext-diff",
                    "--"
                ],
            )
            .await?;
        let counts: HashMap<String, Counts> = parse_numstat(&numstat)?.into_iter().collect();
        for change in &mut changes {
            if change.status == ChangeStatus::Untracked {
                if let Some(c) = count_untracked(&cwd.join(&change.path)).await {
                    change.binary = c.binary;
                    change.additions = c.additions;
                    change.deletions = c.deletions;
                }
            } else if let Some(c) = counts.get(&change.path) {
                change.binary = c.binary;
                change.additions = c.additions;
                change.deletions = c.deletions;
            }
        }
        Ok(changes)
    }

    /// The unified diff of one file against `HEAD`, at most `cap` bytes.
    ///
    /// An untracked file gets a diff from an empty file. A file without a change gets an
    /// empty diff. `path` is relative to `cwd`. The caller must check it.
    pub async fn file_diff(&self, cwd: &Path, path: &str, cap: usize) -> Result<DiffText> {
        if path.is_empty() || path.contains('\0') {
            return Err(Error::InvalidInput(format!("bad path: {path:?}")));
        }
        let base = self.compare_base(cwd).await?;
        let (out, truncated) = self
            .run_capped(
                Some(cwd),
                args![
                    "--literal-pathspecs",
                    "diff",
                    base,
                    "--relative",
                    "--no-ext-diff",
                    "--no-color",
                    "--",
                    path
                ],
                cap,
                &[0],
            )
            .await?;
        if !out.is_empty() {
            return Ok(text_of(out, truncated));
        }
        let others = self
            .run(
                Some(cwd),
                args![
                    "--literal-pathspecs",
                    "ls-files",
                    "-z",
                    "--others",
                    "--exclude-standard",
                    "--",
                    path
                ],
            )
            .await?;
        if others.is_empty() {
            return Ok(DiffText {
                diff: String::new(),
                truncated: false,
            });
        }
        // `--no-index` exits with 1 when the files differ.
        let (out, truncated) = self
            .run_capped(
                Some(cwd),
                args![
                    "diff",
                    "--no-index",
                    "--no-ext-diff",
                    "--no-color",
                    "--",
                    "/dev/null",
                    path
                ],
                cap,
                &[0, 1],
            )
            .await?;
        Ok(text_of(out, truncated))
    }
}

/// Make text from cut bytes. A cut in the middle of a character drops that character.
fn text_of(mut bytes: Vec<u8>, truncated: bool) -> DiffText {
    if truncated && let Err(e) = std::str::from_utf8(&bytes) {
        // `error_len() == None` means that the text ends inside a character.
        if e.error_len().is_none() {
            bytes.truncate(e.valid_up_to());
        }
    }
    DiffText {
        diff: String::from_utf8_lossy(&bytes).into_owned(),
        truncated,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Counts {
    additions: Option<u32>,
    deletions: Option<u32>,
    binary: bool,
}

async fn count_untracked(path: &Path) -> Option<Counts> {
    use tokio::io::AsyncReadExt;
    // A symlink is not followed: it could point outside of the worktree.
    let meta = tokio::fs::symlink_metadata(path).await.ok()?;
    if !meta.is_file() {
        return None;
    }
    if meta.len() > COUNT_LIMIT {
        return Some(Counts {
            additions: None,
            deletions: None,
            binary: false,
        });
    }
    let mut data = Vec::new();
    let mut file = tokio::fs::File::open(path).await.ok()?;
    (&mut file)
        .take(COUNT_LIMIT + 1)
        .read_to_end(&mut data)
        .await
        .ok()?;
    if data.contains(&0) {
        return Some(Counts {
            additions: None,
            deletions: None,
            binary: true,
        });
    }
    let mut lines = data.iter().filter(|b| **b == b'\n').count();
    if data.last().is_some_and(|b| *b != b'\n') {
        lines += 1;
    }
    Some(Counts {
        additions: Some(u32::try_from(lines).unwrap_or(u32::MAX)),
        deletions: Some(0),
        binary: false,
    })
}

fn utf8(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

/// Parse `git status --porcelain=v2 -z`.
fn parse_status(out: &[u8]) -> Result<Vec<Change>> {
    let mut changes = Vec::new();
    let mut records = out.split(|b| *b == 0).filter(|r| !r.is_empty());
    while let Some(rec) = records.next() {
        let bad = || Error::Parse(format!("status record: {:?}", utf8(rec)));
        match rec[0] {
            b'?' => {
                let path = rec.get(2..).ok_or_else(bad)?;
                changes.push(Change {
                    path: utf8(path),
                    status: ChangeStatus::Untracked,
                    old_path: None,
                    additions: None,
                    deletions: None,
                    binary: false,
                });
            }
            b'1' | b'2' | b'u' => {
                let kind = rec[0];
                // `1 XY sub mH mI mW hH hI path`
                // `2 XY sub mH mI mW hH hI Xscore path`, then the old path as a record
                // `u XY sub m1 m2 m3 mW h1 h2 h3 path`
                let fields = match kind {
                    b'1' => 9,
                    b'2' => 10,
                    _ => 11,
                };
                // A name that is not UTF-8 becomes lossy text. It must not fail the list.
                let text = String::from_utf8_lossy(rec);
                let mut parts = text.splitn(fields, ' ');
                let _kind = parts.next();
                let xy = parts.next().ok_or_else(bad)?.as_bytes();
                let path = parts.last().ok_or_else(bad)?;
                if xy.len() != 2 {
                    return Err(bad());
                }
                let old_path = if kind == b'2' {
                    Some(utf8(records.next().ok_or_else(bad)?))
                } else {
                    None
                };
                let has = |c: u8| xy.contains(&c);
                let status = if kind == b'2' && has(b'R') {
                    ChangeStatus::Renamed
                } else if has(b'D') && !has(b'A') {
                    ChangeStatus::Deleted
                } else if xy[0] == b'A' || kind == b'2' {
                    ChangeStatus::Added
                } else {
                    ChangeStatus::Modified
                };
                changes.push(Change {
                    path: path.to_owned(),
                    status,
                    old_path,
                    additions: None,
                    deletions: None,
                    binary: false,
                });
            }
            _ => {}
        }
    }
    Ok(changes)
}

/// Parse `git diff --numstat -z`. The result maps the new path to the counts.
fn parse_numstat(out: &[u8]) -> Result<Vec<(String, Counts)>> {
    let mut result = Vec::new();
    let mut records = out.split(|b| *b == 0).filter(|r| !r.is_empty());
    while let Some(rec) = records.next() {
        let bad = || Error::Parse(format!("numstat record: {:?}", utf8(rec)));
        let text = String::from_utf8_lossy(rec);
        let mut parts = text.splitn(3, '\t');
        let (Some(add), Some(del), Some(path)) = (parts.next(), parts.next(), parts.next()) else {
            return Err(bad());
        };
        // A rename has an empty path here. The next two records are the old and new path.
        let path = if path.is_empty() {
            let _old = records.next().ok_or_else(bad)?;
            utf8(records.next().ok_or_else(bad)?)
        } else {
            path.to_owned()
        };
        let counts = if add == "-" && del == "-" {
            Counts {
                additions: None,
                deletions: None,
                binary: true,
            }
        } else {
            Counts {
                additions: Some(add.parse().map_err(|_| bad())?),
                deletions: Some(del.parse().map_err(|_| bad())?),
                binary: false,
            }
        };
        result.push((path, counts));
    }
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn status_parses_all_kinds() {
        let out = b"1 .M N... 100644 100644 100644 aaa bbb dir/a b.rs\0\
2 R. N... 100644 100644 100644 aaa bbb R100 new name.rs\0old name.rs\0\
1 D. N... 100644 000000 000000 aaa 000 gone.rs\0\
1 A. N... 000000 100644 100644 000 bbb added.rs\0\
u UU N... 1 2 3 4 aaa bbb ccc conflict.rs\0\
? -dash.txt\0";
        let c = parse_status(out).unwrap();
        assert_eq!(c.len(), 6);
        assert_eq!(c[0].path, "dir/a b.rs");
        assert_eq!(c[0].status, ChangeStatus::Modified);
        assert_eq!(c[1].path, "new name.rs");
        assert_eq!(c[1].old_path.as_deref(), Some("old name.rs"));
        assert_eq!(c[1].status, ChangeStatus::Renamed);
        assert_eq!(c[2].status, ChangeStatus::Deleted);
        assert_eq!(c[3].status, ChangeStatus::Added);
        assert_eq!(c[4].status, ChangeStatus::Modified);
        assert_eq!(c[5].status, ChangeStatus::Untracked);
        assert_eq!(c[5].path, "-dash.txt");
    }

    #[test]
    fn numstat_parses_rename_and_binary() {
        let out = b"3\t1\tsrc/a b.rs\0-\t-\timg.png\x000\t0\t\0old.rs\0new.rs\0";
        let r = parse_numstat(out).unwrap();
        assert_eq!(r.len(), 3);
        assert_eq!(r[0].0, "src/a b.rs");
        assert_eq!(r[0].1.additions, Some(3));
        assert!(r[1].1.binary);
        assert_eq!(r[2].0, "new.rs");
    }

    #[test]
    fn cut_text_drops_a_partial_character() {
        let bytes = "aé".as_bytes()[..2].to_vec();
        assert_eq!(text_of(bytes, true).diff, "a");
    }
}
