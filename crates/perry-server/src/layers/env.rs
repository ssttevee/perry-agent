//! The effective environment of a workspace (design-v9 section 11.2).
//!
//! [`merge`] is a pure function. It applies the workspace rows over the instance rows and
//! replaces `{WORKSPACE}`. It leaves `${NAME}` as it is: the place where the command runs
//! expands it (the runner or the executor).

use std::collections::BTreeMap;

use perry_protocol::env_settings::{
    EffectiveEnvVar, EnvSource, EnvVar, WORKSPACE_TOKEN, WORKSPACE_TOKEN_ESCAPE,
};

use crate::db::{Db, DbError, EnvRow};

/// The result of [`merge`]. Both lists are sorted by name.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Merged {
    /// The instance list after the token replacement.
    pub inherited: Vec<EnvVar>,
    /// The result for the workspace, with the source of each value.
    pub effective: Vec<EffectiveEnvVar>,
}

impl Merged {
    /// The effective variables as a map. This is what the server pushes.
    pub fn to_map(&self) -> BTreeMap<String, String> {
        self.effective
            .iter()
            .map(|v| (v.name.clone(), v.value.clone()))
            .collect()
    }
}

/// Replace `{WORKSPACE}` with `workspace_id`. `{{WORKSPACE}}` gives the literal `{WORKSPACE}`.
/// The replacement runs once, so the result is never scanned again.
pub fn replace_workspace_token(value: &str, workspace_id: &str) -> String {
    let mut out = String::with_capacity(value.len());
    let mut rest = value;
    while let Some(at) = rest.find('{') {
        out.push_str(&rest[..at]);
        rest = &rest[at..];
        if let Some(after) = rest.strip_prefix(WORKSPACE_TOKEN_ESCAPE) {
            out.push_str(WORKSPACE_TOKEN);
            rest = after;
        } else if let Some(after) = rest.strip_prefix(WORKSPACE_TOKEN) {
            out.push_str(workspace_id);
            rest = after;
        } else {
            out.push('{');
            rest = &rest[1..];
        }
    }
    out.push_str(rest);
    out
}

/// Merge the instance rows and the rows of one workspace.
///
/// - A workspace value replaces the instance value of the same name.
/// - A workspace row with `unset` removes the instance variable (and never adds one).
/// - `{WORKSPACE}` is replaced in all values.
pub fn merge(instance: &[EnvRow], workspace: &[EnvRow], workspace_id: &str) -> Merged {
    let value_of = |row: &EnvRow| {
        replace_workspace_token(row.value.as_deref().unwrap_or_default(), workspace_id)
    };
    let mut inherited = Vec::new();
    let mut effective: BTreeMap<String, (String, EnvSource)> = BTreeMap::new();
    for row in instance.iter().filter(|r| !r.unset) {
        let value = value_of(row);
        inherited.push(EnvVar {
            name: row.name.clone(),
            value: value.clone(),
        });
        effective.insert(row.name.clone(), (value, EnvSource::Instance));
    }
    for row in workspace {
        if row.unset {
            effective.remove(&row.name);
        } else {
            effective.insert(row.name.clone(), (value_of(row), EnvSource::Workspace));
        }
    }
    inherited.sort_by(|a, b| a.name.cmp(&b.name));
    Merged {
        inherited,
        effective: effective
            .into_iter()
            .map(|(name, (value, source))| EffectiveEnvVar {
                name,
                value,
                source,
            })
            .collect(),
    }
}

/// Read the two levels and merge them for one workspace.
pub async fn effective(db: &Db, workspace_id: &str) -> Result<Merged, DbError> {
    let instance = db.list_env(None).await?;
    let own = db.list_env(Some(workspace_id)).await?;
    Ok(merge(&instance.rows, &own.rows, workspace_id))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn set(name: &str, value: &str) -> EnvRow {
        EnvRow {
            name: name.into(),
            value: Some(value.into()),
            unset: false,
        }
    }

    fn unset(name: &str) -> EnvRow {
        EnvRow {
            name: name.into(),
            value: None,
            unset: true,
        }
    }

    fn pairs(m: &Merged) -> Vec<(&str, &str, EnvSource)> {
        m.effective
            .iter()
            .map(|v| (v.name.as_str(), v.value.as_str(), v.source))
            .collect()
    }

    #[test]
    fn a_workspace_value_overrides_and_keeps_the_instance_value_in_inherited() {
        let m = merge(
            &[set("A", "1"), set("B", "2")],
            &[set("B", "w"), set("C", "3")],
            "ws1",
        );
        assert_eq!(
            pairs(&m),
            vec![
                ("A", "1", EnvSource::Instance),
                ("B", "w", EnvSource::Workspace),
                ("C", "3", EnvSource::Workspace),
            ]
        );
        assert_eq!(m.inherited.len(), 2);
        assert_eq!(m.inherited[1].value, "2");
    }

    #[test]
    fn unset_removes_the_instance_variable_only_for_the_workspace() {
        let m = merge(
            &[set("A", "1"), set("B", "2")],
            &[unset("A"), unset("Z")],
            "ws1",
        );
        assert_eq!(pairs(&m), vec![("B", "2", EnvSource::Instance)]);
        assert_eq!(m.inherited.len(), 2);
    }

    #[test]
    fn the_workspace_token_is_replaced_and_the_escape_stays_literal() {
        let m = merge(
            &[set("A", "/ws/{WORKSPACE}/x"), set("B", "{{WORKSPACE}}")],
            &[set("C", "{WORKSPACE}-{WORKSPACE}")],
            "W9",
        );
        assert_eq!(
            pairs(&m),
            vec![
                ("A", "/ws/W9/x", EnvSource::Instance),
                ("B", "{WORKSPACE}", EnvSource::Instance),
                ("C", "W9-W9", EnvSource::Workspace),
            ]
        );
        assert_eq!(m.inherited[0].value, "/ws/W9/x");
    }

    #[test]
    fn other_braces_and_the_target_expansion_stay_as_they_are() {
        assert_eq!(
            replace_workspace_token("${PERRY_CACHE_DIR}/{x}/{WORKSPACE", "w"),
            "${PERRY_CACHE_DIR}/{x}/{WORKSPACE"
        );
        assert_eq!(replace_workspace_token("{", "w"), "{");
        assert_eq!(replace_workspace_token("ü{WORKSPACE}ü", "w"), "üwü");
        // The replaced text is not scanned again.
        assert_eq!(
            replace_workspace_token("{WORKSPACE}", "{WORKSPACE}"),
            "{WORKSPACE}"
        );
    }

    #[test]
    fn the_output_is_sorted_and_the_map_has_the_effective_values() {
        let m = merge(&[set("B", "2")], &[set("A", "1")], "w");
        let names: Vec<_> = m.effective.iter().map(|v| v.name.as_str()).collect();
        assert_eq!(names, ["A", "B"]);
        assert_eq!(m.to_map().get("B").map(String::as_str), Some("2"));
    }
}
