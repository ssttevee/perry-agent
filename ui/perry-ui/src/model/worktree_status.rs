//! The text of the worktree status in the top bar (WI-044): the commits ahead of and behind the
//! base branch, and the number of changed files. The views are in `views/worktree_status.rs`.

use perry_protocol::runner::WorktreeStatus;

/// The text for a status: `↑2 ↓1 · 3 changed`. The changed count is left out when it is 0.
pub fn status_label(status: &WorktreeStatus) -> String {
    let mut text = format!("↑{} ↓{}", status.ahead, status.behind);
    if status.changed_files > 0 {
        text.push_str(&format!(" · {} changed", status.changed_files));
    }
    text
}

/// The text when the status cannot be read (the base branch is gone, or the runner failed).
pub const UNAVAILABLE: &str = "status unavailable";

#[cfg(test)]
mod tests {
    use super::*;

    fn status(ahead: u32, behind: u32, changed_files: u32) -> WorktreeStatus {
        WorktreeStatus {
            branch: "perry/x".into(),
            ahead,
            behind,
            changed_files,
        }
    }

    #[test]
    fn the_label_has_the_counts() {
        assert_eq!(status_label(&status(2, 1, 3)), "↑2 ↓1 · 3 changed");
        assert_eq!(status_label(&status(0, 0, 0)), "↑0 ↓0");
        assert_eq!(status_label(&status(1, 0, 1)), "↑1 ↓0 · 1 changed");
    }
}
