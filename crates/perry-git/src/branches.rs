use std::path::Path;

use crate::command::{Git, args};
use crate::error::Result;

/// One branch of a repository.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BranchEntry {
    /// The short name. A remote-tracking branch has its remote in the name, for example
    /// `origin/main`.
    pub name: String,
    /// True for a remote-tracking branch.
    pub remote: bool,
}

impl Git {
    /// List the local and remote-tracking branches of `repo`.
    ///
    /// - `query` keeps the names that contain the text (not case sensitive).
    /// - A remote-tracking branch is left out when a local branch has the same short name.
    ///   `origin/HEAD` is left out.
    /// - The local branches come first. Each group is sorted by name.
    /// - The result has at most `limit` entries.
    ///
    /// The function does not fetch.
    pub async fn list_branches(
        &self,
        repo: &Path,
        query: Option<&str>,
        limit: usize,
    ) -> Result<Vec<BranchEntry>> {
        let out = self
            .run_text(
                Some(repo),
                args![
                    "for-each-ref",
                    "--format=%(refname)",
                    "refs/heads",
                    "refs/remotes"
                ],
            )
            .await?;
        let needle = query.map(str::to_lowercase).filter(|q| !q.is_empty());
        let mut local = Vec::new();
        let mut remote = Vec::new();
        for line in out.lines() {
            if let Some(name) = line.strip_prefix("refs/heads/") {
                local.push(name.to_owned());
            } else if let Some(name) = line.strip_prefix("refs/remotes/") {
                // `refs/remotes/<remote>/HEAD` is a pointer, not a branch.
                if name.ends_with("/HEAD") || !name.contains('/') {
                    continue;
                }
                remote.push(name.to_owned());
            }
        }
        local.sort();
        remote.sort();
        let short_remote = |name: &str| {
            name.split_once('/')
                .map_or(name.to_owned(), |x| x.1.to_owned())
        };
        let mut items: Vec<BranchEntry> = local
            .iter()
            .cloned()
            .map(|name| BranchEntry {
                name,
                remote: false,
            })
            .collect();
        items.extend(
            remote
                .into_iter()
                .filter(|name| !local.contains(&short_remote(name)))
                .map(|name| BranchEntry { name, remote: true }),
        );
        Ok(items
            .into_iter()
            .filter(|b| {
                needle
                    .as_deref()
                    .is_none_or(|q| b.name.to_lowercase().contains(q))
            })
            .take(limit)
            .collect())
    }
}
