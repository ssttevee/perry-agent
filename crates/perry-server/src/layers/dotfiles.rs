//! The effective dotfiles of a workspace (design-v11 section 4).
//!
//! [`merge`] is a pure function. A workspace file replaces the instance file of the same path,
//! and a workspace `unset` entry hides it. Paths that differ only in ASCII case are the same
//! path, because macOS and Windows fold case. The spelling of the workspace wins.

use std::collections::BTreeMap;

use perry_protocol::dotfiles::{
    self as proto, DotfileEntry, DotfileSource, EffectiveDotfile, InheritedDotfile,
};

use crate::db::{Db, DbError, DotfileRow};

/// The result of [`merge`]. Both lists are sorted by path.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Merged {
    /// The files of the instance level.
    pub inherited: Vec<InheritedDotfile>,
    /// The result for the workspace, with the source of each file.
    pub effective: Vec<EffectiveDotfile>,
}

impl Merged {
    /// The effective files as the entries that the server pushes.
    pub fn to_entries(&self) -> Vec<DotfileEntry> {
        self.effective
            .iter()
            .map(|f| DotfileEntry {
                path: f.path.clone(),
                content: f.content.clone(),
            })
            .collect()
    }

    /// Check the effective set (the limit, file and folder conflicts, case twins).
    pub fn check(&self) -> Result<(), String> {
        proto::check_set(self.effective.iter().map(|f| f.path.as_str()))
    }
}

/// Merge the rows of the instance level and of one workspace.
pub fn merge(instance: &[DotfileRow], workspace: &[DotfileRow]) -> Merged {
    let mut inherited: Vec<InheritedDotfile> = instance
        .iter()
        .filter(|r| !r.unset)
        .map(|r| InheritedDotfile {
            path: r.path.clone(),
            content: r.content.clone().unwrap_or_default(),
        })
        .collect();
    inherited.sort_by(|a, b| a.path.cmp(&b.path));
    let mut effective: BTreeMap<String, EffectiveDotfile> = BTreeMap::new();
    for f in &inherited {
        effective.insert(
            f.path.to_ascii_lowercase(),
            EffectiveDotfile {
                path: f.path.clone(),
                content: f.content.clone(),
                source: DotfileSource::Instance,
            },
        );
    }
    for row in workspace {
        let key = row.path.to_ascii_lowercase();
        if row.unset {
            effective.remove(&key);
        } else {
            effective.insert(
                key,
                EffectiveDotfile {
                    path: row.path.clone(),
                    content: row.content.clone().unwrap_or_default(),
                    source: DotfileSource::Workspace,
                },
            );
        }
    }
    let mut effective: Vec<_> = effective.into_values().collect();
    effective.sort_by(|a, b| a.path.cmp(&b.path));
    Merged {
        inherited,
        effective,
    }
}

/// Read the two levels and merge them for one workspace.
pub async fn effective(db: &Db, workspace_id: &str) -> Result<Merged, DbError> {
    let instance = db.list_dotfiles(None).await?;
    let own = db.list_dotfiles(Some(workspace_id)).await?;
    Ok(merge(&instance, &own))
}

/// Lock the dotfiles for a change. Hold the guard from the check of the effective sets to the
/// save, so that two requests cannot save files that conflict. One lock for all levels: the
/// instance level changes the set of every workspace.
pub async fn lock() -> tokio::sync::MutexGuard<'static, ()> {
    static LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());
    LOCK.lock().await
}

#[cfg(test)]
mod tests {
    use super::*;

    fn file(path: &str, content: &str) -> DotfileRow {
        DotfileRow {
            id: path.into(),
            workspace_id: None,
            path: path.into(),
            content: Some(content.into()),
            unset: false,
            updated_by: "u".into(),
            updated_at: "t".into(),
            revision: 1,
        }
    }

    fn unset(path: &str) -> DotfileRow {
        DotfileRow {
            content: None,
            unset: true,
            ..file(path, "")
        }
    }

    fn pairs(m: &Merged) -> Vec<(&str, &str, DotfileSource)> {
        m.effective
            .iter()
            .map(|f| (f.path.as_str(), f.content.as_str(), f.source))
            .collect()
    }

    #[test]
    fn a_workspace_file_replaces_the_instance_file() {
        let m = merge(
            &[file(".a", "1"), file(".b", "2")],
            &[file(".b", "w"), file(".c", "3")],
        );
        assert_eq!(
            pairs(&m),
            vec![
                (".a", "1", DotfileSource::Instance),
                (".b", "w", DotfileSource::Workspace),
                (".c", "3", DotfileSource::Workspace),
            ]
        );
        // The instance list stays as it is.
        assert_eq!(m.inherited.len(), 2);
        assert_eq!(m.inherited[1].content, "2");
    }

    #[test]
    fn unset_hides_the_instance_file_only_for_the_workspace() {
        let m = merge(
            &[file(".a", "1"), file(".b", "2")],
            &[unset(".a"), unset(".z")],
        );
        assert_eq!(pairs(&m), vec![(".b", "2", DotfileSource::Instance)]);
        assert_eq!(m.inherited.len(), 2);
    }

    #[test]
    fn an_empty_file_is_a_file_and_not_an_unset_entry() {
        let m = merge(&[file(".a", "1")], &[file(".a", "")]);
        assert_eq!(pairs(&m), vec![(".a", "", DotfileSource::Workspace)]);
    }

    #[test]
    fn paths_that_differ_in_case_are_one_path() {
        let m = merge(&[file(".Gitconfig", "i")], &[file(".gitconfig", "w")]);
        assert_eq!(
            pairs(&m),
            vec![(".gitconfig", "w", DotfileSource::Workspace)]
        );
        let m = merge(&[file(".Gitconfig", "i")], &[unset(".GITCONFIG")]);
        assert!(m.effective.is_empty());
    }

    #[test]
    fn the_effective_set_is_checked() {
        let m = merge(&[file(".ssh", "x")], &[file(".ssh/config", "y")]);
        assert!(m.check().is_err());
        let m = merge(
            &[file(".ssh", "x")],
            &[unset(".ssh"), file(".ssh/config", "y")],
        );
        assert!(m.check().is_ok());
        assert_eq!(m.to_entries().len(), 1);
    }
}
