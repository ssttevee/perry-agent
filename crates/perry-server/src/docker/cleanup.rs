//! Clean-up of orphan Docker resources (WI-025).
//!
//! An orphan is a container or a volume that Perry made (label `perry.managed=true`), that has
//! the label `perry.workspace=<id>`, and whose workspace has no row in the database. The
//! server only reports orphans at its start. [`cleanup_orphans`] removes them on request
//! (`perry-server cleanup-orphans --apply`).
//!
//! Safety rules:
//!
//! - A resource is a candidate only if the labels `perry.managed`, `perry.workspace` and
//!   `perry.kind` are valid, and the name is the name that Perry gives to that workspace and
//!   kind. Any other resource is reported as skipped and is never touched.
//! - The call checks the workspace row and the labels again right before each removal.
//! - Containers go first. A volume that a container still uses is not removed (no force).
//! - A database error or a Docker list error stops the call before any removal.
//! - With `apply`, a database that has no workspace row is refused when orphans exist. The
//!   caller must pass `allow_empty_database` to remove them.
//! - Without `apply` the call changes nothing.

use std::collections::HashSet;

use perry_protocol::WorkspaceId;

use super::api::{DockerApi, DockerError, Labels};
use super::runtime::{
    LABEL_KIND, LABEL_MANAGED, LABEL_WORKSPACE, RuntimeError, container_name, data_volume_name,
    docker_volume_name, ignore_not_found, managed_labels,
};
use crate::db::{Db, WorkspaceFilter};

/// The kind of a resource.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ResourceKind {
    Container,
    Volume,
}

/// What happened to one resource.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CleanupOutcome {
    /// An orphan. A dry run only reports it.
    Found,
    /// The resource was removed.
    Removed,
    /// The resource is not removed, with the reason. For example the labels or the name are
    /// not valid, or the workspace row exists now.
    Skipped(String),
    /// The removal failed, with the error text.
    Failed(String),
}

/// One resource in the report.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CleanupItem {
    pub kind: ResourceKind,
    pub name: String,
    /// The value of the label `perry.workspace`, if the resource has one.
    pub workspace_id: Option<String>,
    pub outcome: CleanupOutcome,
}

/// The result of [`cleanup_orphans`].
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct CleanupReport {
    pub items: Vec<CleanupItem>,
}

impl CleanupReport {
    /// The items with an outcome.
    pub fn with(&self, f: impl Fn(&CleanupOutcome) -> bool) -> Vec<&CleanupItem> {
        self.items.iter().filter(|i| f(&i.outcome)).collect()
    }

    /// True if a removal failed.
    pub fn has_failures(&self) -> bool {
        self.items
            .iter()
            .any(|i| matches!(i.outcome, CleanupOutcome::Failed(_)))
    }
}

/// Find the orphan containers and volumes, and remove them if `apply` is true.
///
/// Run it when the server is stopped. A running server holds the lifecycle locks of its
/// workspaces, and this call cannot take them. The checks before each removal make a run
/// against a live server safe for resources of existing workspaces, but do not stop it.
pub async fn cleanup_orphans(
    db: &Db,
    docker: &dyn DockerApi,
    apply: bool,
    allow_empty_database: bool,
) -> Result<CleanupReport, RuntimeError> {
    let known: HashSet<String> = db
        .list_workspaces(WorkspaceFilter {
            member_user_id: None,
            include_archived: true,
        })
        .await?
        .into_iter()
        .map(|w| w.id)
        .collect();
    let managed = managed_labels();
    let containers = docker.list_containers(&managed).await?;
    let volumes = docker.list_volumes(&managed).await?;

    let mut report = CleanupReport::default();
    let mut candidates: Vec<(ResourceKind, String, String)> = Vec::new();
    for c in &containers {
        match check(ResourceKind::Container, &c.name, &c.labels) {
            Ok(id) if known.contains(&id) => {}
            Ok(id) => candidates.push((ResourceKind::Container, c.name.clone(), id)),
            Err(reason) => {
                report
                    .items
                    .push(skipped(ResourceKind::Container, &c.name, &c.labels, reason))
            }
        }
    }
    for v in &volumes {
        match check(ResourceKind::Volume, &v.name, &v.labels) {
            Ok(id) if known.contains(&id) => {}
            Ok(id) => candidates.push((ResourceKind::Volume, v.name.clone(), id)),
            Err(reason) => {
                report
                    .items
                    .push(skipped(ResourceKind::Volume, &v.name, &v.labels, reason))
            }
        }
    }
    // A database without any workspace can belong to another instance (a wrong config
    // file). Then every resource would look like an orphan.
    if apply && known.is_empty() && !candidates.is_empty() && !allow_empty_database {
        return Err(RuntimeError::Conflict(
            "the database has no workspace, but Docker has Perry resources. \
             Check that the config file belongs to the server that made them"
                .to_owned(),
        ));
    }
    // Containers first, so that the volumes are free.
    candidates.sort_by_key(|(kind, name, _)| (*kind == ResourceKind::Volume, name.clone()));

    for (kind, name, id) in candidates {
        let outcome = if apply {
            match remove_one(db, docker, kind, &name, &id).await {
                Ok(outcome) => outcome,
                Err(e) => CleanupOutcome::Failed(e.to_string()),
            }
        } else {
            CleanupOutcome::Found
        };
        match &outcome {
            CleanupOutcome::Removed => tracing::info!(resource = %name, "orphan removed"),
            CleanupOutcome::Failed(e) => {
                tracing::warn!(resource = %name, error = %e, "orphan not removed");
            }
            _ => {}
        }
        report.items.push(CleanupItem {
            kind,
            name,
            workspace_id: Some(id),
            outcome,
        });
    }
    Ok(report)
}

fn skipped(kind: ResourceKind, name: &str, labels: &Labels, reason: String) -> CleanupItem {
    CleanupItem {
        kind,
        name: name.to_owned(),
        workspace_id: labels.get(LABEL_WORKSPACE).cloned(),
        outcome: CleanupOutcome::Skipped(reason),
    }
}

/// Check the labels and the name. Returns the workspace ID.
fn check(kind: ResourceKind, name: &str, labels: &Labels) -> Result<String, String> {
    if labels.get(LABEL_MANAGED).map(String::as_str) != Some("true") {
        return Err("the label perry.managed is not true".to_owned());
    }
    let id = labels
        .get(LABEL_WORKSPACE)
        .ok_or_else(|| "the label perry.workspace is missing".to_owned())?;
    if id.parse::<WorkspaceId>().is_err() {
        return Err("the label perry.workspace is not a workspace ID".to_owned());
    }
    let res_kind = labels.get(LABEL_KIND).map(String::as_str);
    let expected = match (kind, res_kind) {
        (ResourceKind::Container, Some("runner")) => container_name(id),
        (ResourceKind::Volume, Some("data")) => data_volume_name(id),
        (ResourceKind::Volume, Some("docker")) => docker_volume_name(id),
        _ => return Err("the label perry.kind does not fit the resource".to_owned()),
    };
    if name != expected {
        return Err(format!("the name is not the expected name {expected}"));
    }
    Ok(id.clone())
}

/// Remove one resource after a new check of the row and the labels.
pub(super) async fn remove_one(
    db: &Db,
    docker: &dyn DockerApi,
    kind: ResourceKind,
    name: &str,
    id: &str,
) -> Result<CleanupOutcome, RuntimeError> {
    if db.get_workspace(id).await?.is_some() {
        return Ok(CleanupOutcome::Skipped(
            "the workspace row exists now".to_owned(),
        ));
    }
    match kind {
        ResourceKind::Container => {
            let Some(c) = docker.inspect_container(name).await? else {
                return Ok(CleanupOutcome::Removed);
            };
            if let Err(reason) = check(kind, &c.name, &c.labels).and_then(|got| {
                (got == id)
                    .then_some(())
                    .ok_or_else(|| "the workspace label changed".to_owned())
            }) {
                return Ok(CleanupOutcome::Skipped(reason));
            }
            if c.running {
                ignore_not_found(docker.stop_container(&c.id, STOP_TIMEOUT_SECS).await)?;
            }
            ignore_not_found(docker.remove_container(&c.id).await)?;
        }
        ResourceKind::Volume => {
            let Some(v) = docker.inspect_volume(name).await? else {
                return Ok(CleanupOutcome::Removed);
            };
            if let Err(reason) = check(kind, &v.name, &v.labels).and_then(|got| {
                (got == id)
                    .then_some(())
                    .ok_or_else(|| "the workspace label changed".to_owned())
            }) {
                return Ok(CleanupOutcome::Skipped(reason));
            }
            // No force: Docker refuses to remove a volume that a container uses.
            match docker.remove_volume(name).await {
                Ok(()) | Err(DockerError::NotFound) => {}
                Err(e) => return Err(e.into()),
            }
        }
    }
    Ok(CleanupOutcome::Removed)
}

/// The stop timeout for an orphan container. The runner needs up to 40 s to stop cleanly.
const STOP_TIMEOUT_SECS: u64 = 45;
