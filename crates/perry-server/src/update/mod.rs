//! Self-update with rollback (WI-114, design v8 section 7).
//!
//! The parts:
//!
//! - [`UpdateManager::start`] checks the request, writes an `updates` row (`pulling`) and
//!   starts a task. The task pulls the images, sets the row to `started`, makes the database
//!   copy `perry.db.pre-<id>`, writes `<id>.params` and starts the updater container. The
//!   updater runs `deploy/update.sh <id>` from the deploy directory of the host. It swaps the
//!   server, checks it and rolls back when needed. It writes `<id>.result`.
//! - [`UpdateManager::watch`] finishes the row. It runs at each server start, and after the
//!   task above has started the updater. It reads the result file. A missing result with no
//!   updater means: run `deploy/update.sh --resume <id>` once more.
//! - After `done`, the rollout moves the workspaces to the new image (with a fallback), and
//!   then the server tells the session of the update.
//!
//! A server in one container (WI-125, no Compose) has the same flow. The updater is a helper
//! container from the image of the server itself. It runs `perry-server update-container`
//! ([`container`]) and recreates the server container with the Docker API. The parameters are
//! in `<id>.container.json`. The files are in `<data dir>/update`.
//!
//! The files of an update are in the directory `update_dir`: `<id>.params`, `<id>.state`,
//! `<id>.env.prev`, `<id>.log` and `<id>.result`. The first line of the result is `done`,
//! `rolled_back` or `failed`. The next lines are the reason.

pub mod container;
#[cfg(test)]
mod container_tests;
mod rollout;
mod settings;
#[cfg(test)]
mod tests;

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

pub use rollout::{Rollout, StateRollout};
pub use settings::{
    ContainerMode, DEFAULT_UPDATER_IMAGE, ImageSet, UpdateSettings, image_tag, is_image_name,
    repository_name, retag_workspace_image, sibling_image, valid_image, valid_tag,
};

use crate::app::WorkspaceHost;
use crate::db::{Db, DbError, NewUpdate, Update, UpdateState};
use crate::docker::{ContainerInfo, ContainerSpec, DockerApi, LoadError, LoadedImage};

/// How long an update may run, from its start. After this time the row is `failed`.
pub const MAX_UPDATE_AGE: Duration = Duration::from_secs(10 * 60);

/// The times that tests change.
#[derive(Debug, Clone, Copy)]
pub struct Timing {
    /// The time between two looks at the result file.
    pub poll: Duration,
    pub max_age: Duration,
    /// How long the rollout waits for a busy workspace, and the time between two looks.
    pub busy_wait: Duration,
    pub busy_poll: Duration,
}

impl Default for Timing {
    fn default() -> Self {
        Self {
            poll: Duration::from_secs(2),
            max_age: MAX_UPDATE_AGE,
            busy_wait: Duration::from_secs(120),
            busy_poll: Duration::from_secs(5),
        }
    }
}

/// Why a request does not start an update.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum StartError {
    /// The server cannot update itself. The text says why.
    Unavailable(String),
    /// The request is not valid.
    Invalid(String),
    /// Another update runs.
    Busy,
    Internal(String),
}

impl std::fmt::Display for StartError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Unavailable(t) | Self::Invalid(t) | Self::Internal(t) => f.write_str(t),
            Self::Busy => f.write_str("another update is running"),
        }
    }
}

/// For each target image: `true` when the update must pull it (it came from a tag, and a tag
/// can move), `false` when the update uses the local image and pulls only if it is missing.
/// The plan lives in the task. A server that restarts during an update does not need it.
#[derive(Debug, Clone, Copy, Default)]
struct PullPlan {
    server: bool,
    workspace: bool,
    executor: bool,
}

/// The input of [`UpdateManager::start`]. It is checked.
#[derive(Debug, Clone, Default)]
pub struct StartInput {
    pub tag: Option<String>,
    pub server_image: Option<String>,
    pub workspace_image: Option<String>,
    pub executor_image: Option<String>,
    pub session_id: Option<String>,
}

pub struct UpdateManager {
    db: Db,
    docker: Arc<dyn DockerApi>,
    host: Arc<dyn WorkspaceHost>,
    rollout: Arc<dyn Rollout>,
    /// `Err` when the server cannot update itself.
    settings: Result<UpdateSettings, String>,
    timing: Timing,
    /// The instance default workspace image now.
    workspace_default: Mutex<String>,
    /// How many times this process started an updater for an update.
    launches: Mutex<HashMap<String, u32>>,
    /// Updates for which this process runs a watch.
    watching: Mutex<std::collections::HashSet<String>>,
    start_lock: tokio::sync::Mutex<()>,
    /// One image load at a time (WI-172).
    load_lock: tokio::sync::Mutex<()>,
    /// This manager, for the tasks that outlive a call.
    me: std::sync::Weak<Self>,
}

/// How long one image load can take. It is shorter than the wait of the runner route (45
/// minutes), so the server answers first.
pub const LOAD_DEADLINE: Duration = Duration::from_secs(40 * 60);

/// The name of the updater container of an update.
pub fn updater_name(id: &str) -> String {
    format!("perry-updater-{id}")
}

impl UpdateManager {
    pub fn new(
        db: Db,
        docker: Arc<dyn DockerApi>,
        host: Arc<dyn WorkspaceHost>,
        rollout: Arc<dyn Rollout>,
        settings: Result<UpdateSettings, String>,
        workspace_image: String,
        timing: Timing,
    ) -> Arc<Self> {
        Arc::new_cyclic(|me| Self {
            me: me.clone(),
            db,
            docker,
            host,
            rollout,
            settings,
            timing,
            workspace_default: Mutex::new(workspace_image),
            launches: Mutex::default(),
            watching: Mutex::default(),
            start_lock: tokio::sync::Mutex::new(()),
            load_lock: tokio::sync::Mutex::new(()),
        })
    }

    /// Copy images from the Docker of a workspace container into the Docker of the host
    /// (WI-172). One load at a time: a second call gets [`LoadError::Busy`]. A load that takes
    /// longer than [`LOAD_DEADLINE`] is stopped: the stream is dropped, so the save ends, and
    /// the lock is free again. A caller that stops waiting (the runner has a shorter wait than
    /// this one) never leaves a load that runs on its own for ever.
    pub async fn load_images(
        &self,
        workspace_id: &str,
        images: &[String],
    ) -> Result<Vec<LoadedImage>, LoadError> {
        self.load_images_within(workspace_id, images, LOAD_DEADLINE)
            .await
    }

    async fn load_images_within(
        &self,
        workspace_id: &str,
        images: &[String],
        deadline: Duration,
    ) -> Result<Vec<LoadedImage>, LoadError> {
        // Check the names first, so a bad call never takes the lock.
        crate::docker::parse_names(images)?;
        let _guard = self.load_lock.try_lock().map_err(|_| LoadError::Busy)?;
        let load = crate::docker::load_images(self.docker.as_ref(), workspace_id, images);
        match tokio::time::timeout(deadline, load).await {
            Ok(result) => result,
            Err(_) => Err(LoadError::Failed(format!(
                "the load did not end in {} seconds, so Perry stopped it. Docker can keep the layers that it loaded. No name of the host changed",
                deadline.as_secs()
            ))),
        }
    }

    pub fn settings(&self) -> Result<&UpdateSettings, &str> {
        self.settings.as_ref().map_err(String::as_str)
    }

    pub fn workspace_default(&self) -> String {
        self.workspace_default
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    fn set_workspace_default(&self, image: &str) {
        *self
            .workspace_default
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = image.to_owned();
        self.host.set_default_workspace_image(image);
    }

    /// At server start: the workspace image of the newest finished update is the instance
    /// default. Call it before the host starts the workspaces.
    pub async fn apply_default_image(&self) {
        match self.db.latest_done_update().await {
            Ok(Some(row)) => self.set_workspace_default(&row.to_workspace_image),
            Ok(None) => {}
            Err(err) => tracing::warn!(%err, "cannot read the updates at start"),
        }
    }

    /// The path of the log of an update on the host.
    pub fn log_path(&self, id: &str) -> Option<String> {
        self.settings.as_ref().ok().map(|s| {
            s.host_update_dir
                .join(format!("{id}.log"))
                .display()
                .to_string()
        })
    }

    // ---- start ----

    /// Check the request, write the row and start the task. Returns the row (`pulling`).
    pub async fn start(self: &Arc<Self>, input: StartInput) -> Result<Update, StartError> {
        let settings = self
            .settings
            .as_ref()
            .map_err(|e| StartError::Unavailable(e.clone()))?;
        let (images, plan) = self.resolve_images(settings, &input)?;
        // A value with `/` or `:` in the field of the tag is an image name, not a tag.
        let tag = input.tag.clone().filter(|t| !is_image_name(t));
        let _guard = self.start_lock.lock().await;
        let row = self
            .db
            .create_update(NewUpdate {
                tag,
                from_server_image: settings.server_image.clone(),
                to_server_image: images.server.clone(),
                from_workspace_image: self.workspace_default(),
                to_workspace_image: images.workspace.clone(),
                from_executor_image: images_from_server(&settings.server_image, "executor"),
                to_executor_image: images.executor.clone(),
                session_id: input.session_id.clone(),
            })
            .await
            .map_err(|e| match e {
                DbError::Conflict(_) => StartError::Busy,
                other => StartError::Internal(other.to_string()),
            })?;
        let me = self.clone();
        let task_row = row.clone();
        tokio::spawn(async move { me.run(task_row, plan).await });
        Ok(row)
    }

    /// The images of a request, and how to get each one. An image that comes from a tag is
    /// pulled, because a tag can move. An image name is used from the local Docker when it is
    /// there, and pulled only when it is missing.
    fn resolve_images(
        &self,
        settings: &UpdateSettings,
        input: &StartInput,
    ) -> Result<(ImageSet, PullPlan), StartError> {
        let invalid = StartError::Invalid;
        // A full image name in the field of the tag is the server image.
        let mut tag = input.tag.as_deref();
        let mut named_server = input.server_image.clone();
        if let Some(value) = tag
            && is_image_name(value)
        {
            tag = None;
            named_server.get_or_insert_with(|| value.to_owned());
        }
        let from_tag = match tag {
            Some(tag) => {
                valid_tag(tag).map_err(invalid)?;
                Some(settings.images_for_tag(tag))
            }
            None => None,
        };
        if let Some(image) = &named_server {
            valid_image(image).map_err(StartError::Invalid)?;
        }
        // The pair is the image and "pull always".
        let pick = |explicit: &Option<String>,
                    from_tag: Option<&String>,
                    name: &str|
         -> Result<(String, bool), StartError> {
            if let Some(image) = explicit {
                valid_image(image).map_err(StartError::Invalid)?;
                return Ok((image.clone(), false));
            }
            if let Some(image) = from_tag {
                return Ok((image.clone(), true));
            }
            if let Some(server) = &named_server {
                // A server in one container has no executor image. The name is for the
                // record only, so a server image with a digest and no tag is fine.
                let image = match sibling_image(server, name) {
                    Ok(image) => image,
                    Err(_) if name == "executor" && settings.container.is_some() => {
                        images_from_server(server, name)
                    }
                    Err(reason) => return Err(StartError::Invalid(reason)),
                };
                valid_image(&image).map_err(StartError::Invalid)?;
                return Ok((image, false));
            }
            Err(StartError::Invalid(format!(
                "give a tag, or the {name} image"
            )))
        };
        let (server, pull_server) = match (&named_server, &from_tag) {
            (Some(image), _) => (image.clone(), false),
            (None, Some(t)) => (t.server.clone(), true),
            (None, None) => {
                return Err(StartError::Invalid(
                    "give a tag, or the server image".to_owned(),
                ));
            }
        };
        let (workspace, pull_workspace) = pick(
            &input.workspace_image,
            from_tag.as_ref().map(|i| &i.workspace),
            "workspace",
        )?;
        let (executor, pull_executor) = pick(
            &input.executor_image,
            from_tag.as_ref().map(|i| &i.executor),
            "executor",
        )?;
        Ok((
            ImageSet {
                server,
                workspace,
                executor,
            },
            PullPlan {
                server: pull_server,
                workspace: pull_workspace,
                executor: pull_executor,
            },
        ))
    }

    /// The task of an update: pull, record, back up, start the updater, then watch.
    async fn run(self: Arc<Self>, row: Update, plan: PullPlan) {
        let id = row.id.clone();
        if let Err(reason) = self.prepare_and_launch(&row, plan).await {
            tracing::error!(update = %id, %reason, "the update stopped before the swap");
            self.finish(&row, UpdateState::Failed, Some(&reason)).await;
            return;
        }
        self.watch_update(&id).await;
    }

    async fn pull(&self, image: &str) -> Result<(), String> {
        tracing::info!(image, "pull an image for the update");
        self.docker
            .pull_image(image)
            .await
            .map_err(|e| format!("cannot pull {image}: {e}"))
    }

    /// Pull `image` when it is not present locally.
    async fn ensure_image(&self, image: &str) -> Result<(), String> {
        match self.docker.inspect_image(image).await {
            Ok(Some(id)) => {
                tracing::info!(image, %id, "use the local image for the update");
                Ok(())
            }
            Ok(None) => self.pull(image).await,
            Err(err) => Err(format!("cannot look for {image}: {err}")),
        }
    }

    /// Get an image for the update: pull it when `always`, else use the local image and pull
    /// only when it is missing.
    async fn acquire(&self, image: &str, always: bool) -> Result<(), String> {
        if always {
            self.pull(image).await
        } else {
            self.ensure_image(image).await
        }
    }

    /// Refuse a target server image that has the image ID of the server that runs now.
    async fn refuse_running_image(
        &self,
        settings: &UpdateSettings,
        image: &str,
    ) -> Result<(), String> {
        let running = settings.running_image_id.trim();
        if running.is_empty() {
            tracing::warn!(
                "the image ID of the running server is not known; no check for the same image"
            );
            return Ok(());
        }
        match self.docker.inspect_image(image).await {
            Ok(Some(id)) if id == running => Err(format!(
                "The server already runs this image ({image}, {id}). There is nothing to update. Build a new image, or give another image name."
            )),
            Ok(_) => Ok(()),
            Err(err) => Err(format!("cannot look for {image}: {err}")),
        }
    }

    /// The new override images of the workspaces for the update `row`, without repeats.
    async fn override_images(&self, row: &Update) -> Vec<String> {
        let workspaces = match self
            .db
            .list_workspaces(crate::db::WorkspaceFilter::default())
            .await
        {
            Ok(list) => list,
            Err(err) => {
                tracing::warn!(%err, "cannot list the workspaces for the override images");
                return Vec::new();
            }
        };
        let mut images: Vec<String> = Vec::new();
        for ws in &workspaces {
            if let Some(new) = new_override_of(row, ws)
                && Some(&new) != ws.image_override.as_ref()
                && !images.contains(&new)
            {
                images.push(new);
            }
        }
        images
    }

    async fn prepare_and_launch(&self, row: &Update, plan: PullPlan) -> Result<(), String> {
        let settings = self.settings().map_err(str::to_owned)?;
        // 1. Check: get the images first. A failure changes nothing. An image that comes from
        // a tag is pulled. An image name is used from the local Docker when it is there. A
        // server in one container has no executor container and no updater image: the helper
        // uses the image of the server. The server image is the first in the list.
        let mut images: Vec<(&str, bool)> = vec![
            (row.to_server_image.as_str(), plan.server),
            (row.to_workspace_image.as_str(), plan.workspace),
        ];
        if settings.container.is_none() {
            images.push((row.to_executor_image.as_str(), plan.executor));
            images.push((settings.updater_image.as_str(), true));
        }
        // One image that is in the list two times is got once, and pulled if one of them says so.
        let mut unique: Vec<(&str, bool)> = Vec::new();
        for (image, always) in images {
            match unique.iter_mut().find(|(name, _)| *name == image) {
                Some(entry) => entry.1 |= always,
                None => unique.push((image, always)),
            }
        }
        for (index, (image, always)) in unique.into_iter().enumerate() {
            self.acquire(image, always).await?;
            if index == 0 {
                self.refuse_running_image(settings, image).await?;
            }
        }
        // The new override images of the workspaces. A failed pull here does not stop the
        // update: the rollout tries again and keeps the old override when that fails too.
        for image in self.override_images(row).await {
            if let Err(reason) = self.acquire(&image, plan.workspace).await {
                tracing::warn!(update = %row.id, %reason,
                    "cannot pull a workspace override image; the rollout tries again");
            }
        }
        // A server in one container: check that its container can be copied, before any change.
        if let Some(container) = &settings.container {
            self.check_container_plan(settings, container, row).await?;
        }
        // 2. Record, 3. back up. The copy has the row in the state `started`: a rollback gives
        // the old server a database in which the update is still `started`.
        let backup = settings.data_dir.join(format!("perry.db.pre-{}", row.id));
        let moved = self
            .db
            .mark_update_started(&row.id, &backup.display().to_string())
            .await
            .map_err(|e| e.to_string())?;
        if !moved {
            return Err("the update is not in the state pulling".to_owned());
        }
        self.db
            .backup_into(&backup)
            .await
            .map_err(|e| format!("cannot make the database copy: {e}"))?;
        // 4. Swap: the updater.
        if let Some(container) = &settings.container {
            self.write_container_params(settings, container, row)
                .await?;
        } else {
            self.write_params(settings, row)?;
        }
        self.launch_updater(&row.id, false).await
    }

    /// The inspect data of the own container, and the config of its image.
    async fn own_inspect(
        &self,
        container: &ContainerMode,
    ) -> Result<
        (
            bollard::models::ContainerInspectResponse,
            bollard::models::ImageConfig,
        ),
        String,
    > {
        let own = self
            .docker
            .inspect_container_full(&container.id)
            .await
            .map_err(|e| format!("cannot inspect the server container: {e}"))?
            .ok_or("the server container does not exist")?;
        let image = self
            .docker
            .inspect_image_full(&container.image_id)
            .await
            .map_err(|e| format!("cannot inspect the server image: {e}"))?
            .ok_or("the image of the server container is not present")?;
        Ok((own, image.config.unwrap_or_default()))
    }

    /// Check before the first change that the helper can do its work: the container can be
    /// copied, it is on the workspace network, and the data directory and the update
    /// directory are on mounts (the helper gets the same mounts).
    async fn check_container_plan(
        &self,
        settings: &UpdateSettings,
        container: &ContainerMode,
        row: &Update,
    ) -> Result<(), String> {
        let (own, image_config) = self.own_inspect(container).await?;
        crate::docker::spec_copy::build(
            &own,
            &image_config,
            &row.to_server_image,
            &row.id,
            &crate::docker::spec_copy::EnvReplace::default(),
        )
        .map_err(|e| format!("this server container cannot be updated: {e}"))?;
        let on_network = own
            .network_settings
            .as_ref()
            .and_then(|n| n.networks.as_ref())
            .is_some_and(|n| n.contains_key(&settings.network));
        if !on_network {
            return Err(format!(
                "the server container is not on the network {}. The update must reach the new server there",
                settings.network
            ));
        }
        let mounts: Vec<String> = own
            .mounts
            .iter()
            .flatten()
            .filter_map(|m| m.destination.clone())
            .collect();
        for dir in [&settings.data_dir, &settings.update_dir] {
            if !under_mount(dir, &mounts) {
                return Err(format!(
                    "the directory {} is not on a volume or a bind mount. The update helper could not see its files",
                    dir.display()
                ));
            }
        }
        Ok(())
    }

    async fn write_container_params(
        &self,
        settings: &UpdateSettings,
        container: &ContainerMode,
        row: &Update,
    ) -> Result<(), String> {
        let (own, _) = self.own_inspect(container).await?;
        let params = container::Params {
            id: row.id.clone(),
            name: own
                .name
                .clone()
                .unwrap_or_default()
                .trim_start_matches('/')
                .to_owned(),
            old_container_id: own.id.clone().unwrap_or_default(),
            old_image_id: own.image.clone().unwrap_or_default(),
            to_server_image: row.to_server_image.clone(),
            to_workspace_image: row.to_workspace_image.clone(),
            data_dir: settings.data_dir.display().to_string(),
            network: settings.network.clone(),
            port: container.port,
            timeout_secs: 120,
        };
        params.check()?;
        container::write_params(&settings.update_dir, &params)
            .map_err(|e| format!("cannot write the update parameters: {e}"))
    }

    fn write_params(&self, settings: &UpdateSettings, row: &Update) -> Result<(), String> {
        let backup_name = format!("perry.db.pre-{}", row.id);
        let entries: Vec<(&str, String)> = vec![
            ("PERRY_UPDATE_ID", row.id.clone()),
            ("PERRY_UPDATE_PROJECT", settings.project.clone()),
            (
                "PERRY_UPDATE_DEPLOY_DIR",
                settings.deploy_dir.display().to_string(),
            ),
            (
                "PERRY_UPDATE_ENV_FILE",
                settings.env_file.display().to_string(),
            ),
            (
                "PERRY_UPDATE_COMPOSE_FILE",
                settings
                    .deploy_dir
                    .join("compose.yaml")
                    .display()
                    .to_string(),
            ),
            (
                "PERRY_UPDATE_DIR",
                settings.host_update_dir.display().to_string(),
            ),
            (
                "PERRY_UPDATE_SERVER_IMAGE_FROM",
                row.from_server_image.clone(),
            ),
            ("PERRY_UPDATE_SERVER_IMAGE_TO", row.to_server_image.clone()),
            (
                "PERRY_UPDATE_EXECUTOR_IMAGE_TO",
                row.to_executor_image.clone(),
            ),
            ("PERRY_UPDATE_BACKUP", backup_name),
            ("PERRY_UPDATE_HEALTH_URL", settings.health_url.clone()),
            ("PERRY_UPDATE_UPDATER_IMAGE", settings.updater_image.clone()),
            ("PERRY_UPDATE_TIMEOUT", "120".to_owned()),
        ];
        let mut text = String::new();
        for (key, value) in entries {
            if value.contains(['\'', '\n', '\r']) {
                return Err(format!(
                    "the value of {key} has a character that is not allowed"
                ));
            }
            text.push_str(&format!("{key}='{value}'\n"));
        }
        write_atomic(
            &settings.update_dir.join(format!("{}.params", row.id)),
            &text,
        )
        .map_err(|e| format!("cannot write the update parameters: {e}"))
    }

    /// Start the updater container. It does nothing when the container runs already.
    async fn launch_updater(&self, id: &str, resume: bool) -> Result<(), String> {
        let settings = self.settings().map_err(str::to_owned)?;
        if let Some(container) = &settings.container {
            return self.launch_helper(settings, container, id, resume).await;
        }
        let name = updater_name(id);
        match self.docker.inspect_container(&name).await {
            Ok(Some(c)) if c.running => return Ok(()),
            Ok(Some(c)) => {
                let _ = self.docker.remove_container(&c.id).await;
            }
            Ok(None) => {}
            Err(e) => return Err(format!("cannot look for the updater: {e}")),
        }
        // The image is local after the pull. After a server restart it can be gone.
        if matches!(
            self.docker.inspect_image(&settings.updater_image).await,
            Ok(None)
        ) {
            self.pull(&settings.updater_image).await?;
        }
        let deploy = settings.deploy_dir.display().to_string();
        let mut binds = vec![
            format!("{0}:/var/run/docker.sock", settings.docker_socket),
            format!("{deploy}:{deploy}"),
        ];
        if let Some(extra) = settings.extra_mount() {
            let extra = extra.display().to_string();
            binds.push(format!("{extra}:{extra}"));
        }
        let mut command = vec![
            "sh".to_owned(),
            settings.deploy_dir.join("update.sh").display().to_string(),
        ];
        if resume {
            command.push("--resume".to_owned());
        }
        command.push(id.to_owned());
        let spec = ContainerSpec {
            name: name.clone(),
            image: settings.updater_image.clone(),
            // The script finds its files here (the same path as on the host).
            env: vec![format!(
                "PERRY_UPDATE_DIR={}",
                settings.host_update_dir.display()
            )],
            labels: [("perry.update".to_owned(), id.to_owned())].into(),
            network: settings.network.clone(),
            network_alias: name.clone(),
            binds,
            privileged: false,
            stop_timeout_secs: 10,
            restart_unless_stopped: false,
            command,
            auto_remove: true,
            limits: Default::default(),
        };
        let container = self
            .docker
            .create_container(&spec)
            .await
            .map_err(|e| format!("cannot create the updater: {e}"))?;
        if let Err(e) = self.docker.start_container(&container).await {
            let _ = self.docker.remove_container(&container).await;
            return Err(format!("cannot start the updater: {e}"));
        }
        *self
            .launches
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .entry(id.to_owned())
            .or_default() += 1;
        tracing::info!(update = %id, resume, "the updater started");
        Ok(())
    }

    /// Start the helper container of a server in one container. It runs from the image of
    /// this server with the same mounts (`VolumesFrom`), and it joins the workspace network.
    /// It does nothing when the helper runs already.
    async fn launch_helper(
        &self,
        settings: &UpdateSettings,
        container: &ContainerMode,
        id: &str,
        resume: bool,
    ) -> Result<(), String> {
        use bollard::models::{
            ContainerCreateBody, EndpointSettings, HostConfig, NetworkingConfig, RestartPolicy,
            RestartPolicyNameEnum,
        };
        let name = updater_name(id);
        match self.docker.inspect_container(&name).await {
            // Only a container with the label of this update is the helper. Another container
            // with this name is not ours: do not use it and do not remove it.
            Ok(Some(c)) if !is_helper(&c, id) => {
                return Err(format!(
                    "a container with the name {name} exists, and it is not the helper of this update"
                ));
            }
            Ok(Some(c)) if c.running => return Ok(()),
            Ok(Some(c)) => {
                let _ = self.docker.remove_container(&c.id).await;
            }
            Ok(None) => {}
            Err(e) => return Err(format!("cannot look for the helper: {e}")),
        }
        let (own, _) = self.own_inspect(container).await?;
        let mut command = vec![
            "update-container".to_owned(),
            "--dir".to_owned(),
            settings.update_dir.display().to_string(),
            "--id".to_owned(),
            id.to_owned(),
        ];
        if resume {
            command.push("--resume".to_owned());
        }
        let user = own
            .config
            .as_ref()
            .and_then(|c| c.user.clone())
            .filter(|u| !u.is_empty());
        let env: Vec<String> = ["DOCKER_HOST", "DOCKER_API_VERSION"]
            .iter()
            .filter_map(|k| std::env::var(k).ok().map(|v| format!("{k}={v}")))
            .collect();
        let body = ContainerCreateBody {
            image: Some(container.image_id.clone()),
            cmd: Some(command),
            user,
            env: (!env.is_empty()).then_some(env),
            labels: Some(
                [(
                    crate::docker::spec_copy::LABEL_UPDATE.to_owned(),
                    id.to_owned(),
                )]
                .into(),
            ),
            host_config: Some(HostConfig {
                // The same volumes, binds and the Docker socket as the server.
                volumes_from: Some(vec![container.id.clone()]),
                group_add: own.host_config.as_ref().and_then(|h| h.group_add.clone()),
                network_mode: Some(settings.network.clone()),
                // Docker starts the helper again after a failure, so that a stop in the middle
                // does not leave the update open.
                restart_policy: Some(RestartPolicy {
                    name: Some(RestartPolicyNameEnum::ON_FAILURE),
                    maximum_retry_count: Some(5),
                }),
                ..Default::default()
            }),
            networking_config: Some(NetworkingConfig {
                endpoints_config: Some(
                    [(
                        settings.network.clone(),
                        EndpointSettings {
                            aliases: Some(vec![name.clone()]),
                            ..Default::default()
                        },
                    )]
                    .into(),
                ),
            }),
            ..Default::default()
        };
        let created = self
            .docker
            .create_container_body(&name, body)
            .await
            .map_err(|e| format!("cannot create the helper: {e}"))?;
        if let Err(e) = self.docker.start_container(&created).await {
            let _ = self.docker.remove_container(&created).await;
            return Err(format!("cannot start the helper: {e}"));
        }
        *self
            .launches
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .entry(id.to_owned())
            .or_default() += 1;
        tracing::info!(update = %id, resume, "the helper started");
        Ok(())
    }

    /// Remove the helper container of an update when it does not run. Only a server in one
    /// container has such a container (the Compose updater removes itself).
    async fn remove_helper(&self, id: &str) {
        if !matches!(&self.settings, Ok(s) if s.container.is_some()) {
            return;
        }
        if let Ok(Some(c)) = self.docker.inspect_container(&updater_name(id)).await
            && !c.running
            && is_helper(&c, id)
        {
            let _ = self.docker.remove_container(&c.id).await;
        }
    }

    // ---- finish ----

    /// Read `<id>.result`: the state and the reason.
    fn read_result(&self, id: &str) -> Option<(UpdateState, Option<String>)> {
        let settings = self.settings.as_ref().ok()?;
        let text =
            std::fs::read_to_string(settings.update_dir.join(format!("{id}.result"))).ok()?;
        let (first, rest) = text.split_once('\n').unwrap_or((text.as_str(), ""));
        let state = match first.trim() {
            "done" => UpdateState::Done,
            "rolled_back" => UpdateState::RolledBack,
            "failed" => UpdateState::Failed,
            _ => return None,
        };
        let reason = rest.trim();
        Some((state, (!reason.is_empty()).then(|| reason.to_owned())))
    }

    async fn updater_running(&self, id: &str) -> bool {
        matches!(
            self.docker.inspect_container(&updater_name(id)).await,
            Ok(Some(c)) if c.running
        )
    }

    /// Finish the update `id`: wait for its result (or run the updater again), set the final
    /// state and do what follows. It returns when the row is final. Only one watch runs for
    /// an update in this process.
    pub async fn watch_update(&self, id: &str) {
        if !self
            .watching
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(id.to_owned())
        {
            return;
        }
        self.watch_inner(id).await;
        self.watching
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(id);
    }

    async fn watch_inner(&self, id: &str) {
        loop {
            let row = match self.db.get_update(id).await {
                Ok(Some(row)) => row,
                Ok(None) => return,
                Err(err) => {
                    tracing::warn!(update = %id, %err, "cannot read the update");
                    tokio::time::sleep(self.timing.poll).await;
                    continue;
                }
            };
            if row.state().is_final() {
                return;
            }
            if let Some((state, reason)) = self.read_result(id) {
                self.finish(&row, state, reason.as_deref()).await;
                return;
            }
            if age(&row) > self.timing.max_age {
                self.finish(
                    &row,
                    UpdateState::Failed,
                    Some("the update did not finish in 10 minutes"),
                )
                .await;
                return;
            }
            if !self.updater_running(id).await {
                // The result can have come while we looked at the container.
                if let Some((state, reason)) = self.read_result(id) {
                    self.finish(&row, state, reason.as_deref()).await;
                    return;
                }
                if let Err(reason) = self.restart_updater(&row).await {
                    self.finish(&row, UpdateState::Failed, Some(&reason)).await;
                    return;
                }
            }
            tokio::time::sleep(self.timing.poll).await;
        }
    }

    /// The updater is not running and it wrote no result. Run it again with `--resume`. After
    /// two launches in this process, give up.
    async fn restart_updater(&self, row: &Update) -> Result<(), String> {
        let settings = self.settings().map_err(str::to_owned)?;
        let params = if settings.container.is_some() {
            container::params_path(&settings.update_dir, &row.id)
        } else {
            settings.update_dir.join(format!("{}.params", row.id))
        };
        if !params.exists() {
            return Err("the update did not start: it has no parameter file".to_owned());
        }
        let launches = self
            .launches
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(&row.id)
            .copied()
            .unwrap_or(0);
        if launches >= 2 {
            return Err("the updater stopped without a result".to_owned());
        }
        if row.state() == UpdateState::Pulling {
            return Err("the server stopped while it pulled the images".to_owned());
        }
        tracing::warn!(update = %row.id, "the updater has no result and does not run; run it again");
        self.launch_updater(&row.id, true).await
    }

    /// Set the final state, then do what follows: the rollout (after `done`) and the tell.
    async fn finish(&self, row: &Update, state: UpdateState, reason: Option<&str>) {
        match self.db.finish_update(&row.id, state, reason).await {
            Ok(true) => {}
            Ok(false) => return,
            Err(err) => {
                tracing::error!(update = %row.id, %err, "cannot save the result of the update");
                return;
            }
        }
        tracing::info!(update = %row.id, state = state.as_str(), ?reason, "the update is final");
        self.remove_helper(&row.id).await;
        let Ok(Some(row)) = self.db.get_update(&row.id).await else {
            return;
        };
        self.after_final(&row).await;
    }

    async fn after_final(&self, row: &Update) {
        // Only the newest `done` update sets the default image and moves the workspaces. An
        // older one that waited for its tell must not undo a newer update.
        let latest = matches!(
            self.db.latest_done_update().await,
            Ok(Some(l)) if l.id == row.id
        );
        let notes = if row.state() == UpdateState::Done && latest {
            self.set_workspace_default(&row.to_workspace_image);
            self.run_rollout(row).await
        } else {
            Vec::new()
        };
        self.tell(row, &notes).await;
    }

    /// At server start: finish a row that is `pulling` or `started`, and tell the sessions
    /// that did not get their result yet.
    pub async fn recover(self: &Arc<Self>) {
        match self.db.running_update().await {
            Ok(Some(row)) => {
                if row.state() == UpdateState::Pulling {
                    // The server stopped during the pull. Nothing changed.
                    self.finish(
                        &row,
                        UpdateState::Failed,
                        Some("the server stopped while it pulled the images"),
                    )
                    .await;
                } else {
                    self.watch_update(&row.id).await;
                }
            }
            Ok(None) => {}
            Err(err) => tracing::warn!(%err, "cannot read the updates at start"),
        }
        match self.db.untold_updates().await {
            Ok(rows) => {
                for row in rows {
                    self.after_final(&row).await;
                }
            }
            Err(err) => tracing::warn!(%err, "cannot read the updates at start"),
        }
    }

    // ---- rollout and tell ----

    /// Move the workspaces to the new image. Returns notes for the result prompt.
    async fn run_rollout(&self, row: &Update) -> Vec<String> {
        let mut notes = Vec::new();
        let workspaces = match self
            .db
            .list_workspaces(crate::db::WorkspaceFilter::default())
            .await
        {
            Ok(list) => list,
            Err(err) => {
                tracing::error!(%err, "cannot list the workspaces for the rollout");
                return notes;
            }
        };
        if self.settings.is_err() {
            return notes;
        }
        for ws in workspaces {
            let old_override = ws.image_override.clone();
            let new_override = new_override_of(row, &ws);
            if let Some(new) = &new_override
                && Some(new) != old_override.as_ref()
            {
                // The new image must be here before the workspace uses it. A pull that fails
                // keeps the old override.
                if let Err(reason) = self.ensure_image(new).await {
                    tracing::warn!(workspace = %ws.id, %reason, "the new workspace image is not available");
                    notes.push(format!(
                        "The workspace {} keeps {} because the new image is not available ({reason}).",
                        ws.slug,
                        old_override.as_deref().unwrap_or("its image")
                    ));
                    continue;
                }
                let changes = crate::db::UpdateWorkspace {
                    image_override: Some(Some(new.clone())),
                    ..Default::default()
                };
                if let Err(err) = self.db.update_workspace(&ws.id, changes).await {
                    tracing::warn!(workspace = %ws.id, %err, "cannot set the new workspace image");
                    continue;
                }
            }
            match self.wait_for_idle_check(&ws.id).await {
                crate::app::DriftOutcome::Failed(err) => {
                    notes.push(self.fall_back(row, &ws, old_override, &err).await);
                }
                crate::app::DriftOutcome::Busy => {
                    // The workspace works. It keeps its old container for now. A later task
                    // creates it again, and puts the old image back if that fails.
                    notes.push(format!(
                        "The workspace {} is busy. It changes to the new image when it is idle.",
                        ws.slug
                    ));
                    self.settle_later(row.clone(), ws, old_override);
                }
                _ => {}
            }
        }
        notes
    }

    /// Check a busy workspace again and again (every `busy_wait`, 30 times at most). A failed
    /// new container gets the old image back. The task stops with the server.
    fn settle_later(&self, row: Update, ws: crate::db::Workspace, old_override: Option<String>) {
        let Some(me) = self.me.upgrade() else { return };
        tokio::spawn(async move {
            for _ in 0..30 {
                tokio::time::sleep(me.timing.busy_wait).await;
                match me.rollout.check_workspace(&ws.id).await {
                    crate::app::DriftOutcome::Busy => continue,
                    crate::app::DriftOutcome::Failed(err) => {
                        let note = me.fall_back(&row, &ws, old_override, &err).await;
                        tracing::warn!(workspace = %ws.id, %note, "the late image change failed");
                        return;
                    }
                    _ => return,
                }
            }
        });
    }

    /// Check one workspace. A busy workspace is checked again for a while.
    async fn wait_for_idle_check(&self, ws: &str) -> crate::app::DriftOutcome {
        let deadline = tokio::time::Instant::now() + self.timing.busy_wait;
        loop {
            let outcome = self.rollout.check_workspace(ws).await;
            if outcome != crate::app::DriftOutcome::Busy || tokio::time::Instant::now() >= deadline
            {
                return outcome;
            }
            tokio::time::sleep(self.timing.busy_poll).await;
        }
    }

    /// The new container did not get ready: put the old image back and create it again.
    async fn fall_back(
        &self,
        row: &Update,
        ws: &crate::db::Workspace,
        old_override: Option<String>,
        error: &str,
    ) -> String {
        let old_image = old_override.unwrap_or_else(|| row.from_workspace_image.clone());
        let changes = crate::db::UpdateWorkspace {
            image_override: Some(Some(old_image.clone())),
            ..Default::default()
        };
        let restored = self.db.update_workspace(&ws.id, changes).await;
        let recreated = match restored {
            // A change can fail before the old container is touched, for example when the new
            // image cannot be had (WI-169). Then the container still uses the old image, and a
            // recreate would only end its sessions.
            Ok(updated) => match self.rollout.check_workspace(&ws.id).await {
                crate::app::DriftOutcome::Current | crate::app::DriftOutcome::Recreated => Ok(()),
                _ => self.rollout.recreate_workspace(&updated).await,
            },
            Err(err) => Err(err.to_string()),
        };
        match recreated {
            Ok(()) => format!(
                "The workspace {} did not start with the new image ({error}). It uses {old_image} again.",
                ws.slug
            ),
            Err(err) => format!(
                "The workspace {} did not start with the new image ({error}), and not with {old_image} ({err}).",
                ws.slug
            ),
        }
    }

    /// The text of the result prompt (design v8 section 7, step 7).
    pub fn result_text(&self, row: &Update, notes: &[String]) -> String {
        let name = row
            .tag
            .clone()
            .unwrap_or_else(|| row.to_server_image.clone());
        let log = self
            .log_path(&row.id)
            .map(|p| format!(" The log is in {p}."))
            .unwrap_or_default();
        let reason = row.reason.clone().unwrap_or_else(|| "no reason".to_owned());
        let mut text = match row.state() {
            UpdateState::Done => format!("[Perry] The update to {name} finished."),
            UpdateState::RolledBack => {
                format!("[Perry] The update to {name} was rolled back: {reason}.{log}")
            }
            _ => format!("[Perry] The update to {name} failed: {reason}.{log}"),
        };
        for note in notes {
            text.push(' ');
            text.push_str(note);
        }
        text
    }

    /// Send the result prompt to the session of the update. A session that is gone or archived
    /// gets no prompt, and the row counts as told.
    async fn tell(&self, row: &Update, notes: &[String]) {
        let Some(session) = &row.session_id else {
            let _ = self.db.mark_update_told(&row.id).await;
            return;
        };
        let text = self.result_text(row, notes);
        for attempt in 0..3u32 {
            match self.rollout.tell(session, &text).await {
                Ok(()) => {
                    let _ = self.db.mark_update_told(&row.id).await;
                    return;
                }
                Err(TellError::Gone) => {
                    let _ = self.db.mark_update_told(&row.id).await;
                    return;
                }
                Err(TellError::Failed(err)) => {
                    tracing::warn!(update = %row.id, %err, attempt, "cannot send the result prompt");
                    tokio::time::sleep(self.timing.busy_poll).await;
                }
            }
        }
        // The row stays untold. The next server start tries again.
    }
}

/// Why the result prompt did not go out.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TellError {
    /// The session does not exist or is archived. There is nobody to tell.
    Gone,
    Failed(String),
}

/// The image override that a workspace gets with the update `row`. `None` if it keeps its
/// override. A workspace image of this stack moves with the update.
fn new_override_of(row: &Update, ws: &crate::db::Workspace) -> Option<String> {
    let current = ws.image_override.as_ref()?;
    let moved_default =
        || (current == &row.from_workspace_image).then(|| row.to_workspace_image.clone());
    retag_workspace_image(current, &row.to_workspace_image).or_else(moved_default)
}

/// True when the container is the helper of the update `id` (it has the label of the update).
fn is_helper(c: &ContainerInfo, id: &str) -> bool {
    c.labels
        .get(crate::docker::spec_copy::LABEL_UPDATE)
        .is_some_and(|v| v == id)
}

/// True when `path` is a mount destination or is below one.
fn under_mount(path: &Path, mounts: &[String]) -> bool {
    mounts
        .iter()
        .any(|m| path.starts_with(Path::new(m)) && Path::new(m) != Path::new("/"))
}

/// The age of an update.
fn age(row: &Update) -> Duration {
    chrono::DateTime::parse_from_rfc3339(&row.created_at)
        .ok()
        .and_then(|t| {
            (chrono::Utc::now() - t.with_timezone(&chrono::Utc))
                .to_std()
                .ok()
        })
        .unwrap_or_default()
}

/// `perry-server:x` with the name `executor`: `perry-executor:x`. For the record only.
fn images_from_server(server: &str, name: &str) -> String {
    let tag = image_tag(server)
        .map(|t| format!(":{t}"))
        .unwrap_or_default();
    let repo = server.split('@').next().unwrap_or(server);
    let prefix = match repo.rsplit_once('/') {
        Some((p, _)) => format!("{p}/"),
        None => String::new(),
    };
    format!("{prefix}perry-{name}{tag}")
}

fn write_atomic(path: &Path, text: &str) -> std::io::Result<()> {
    let tmp: PathBuf = path.with_extension("tmp");
    std::fs::write(&tmp, text)?;
    std::fs::rename(&tmp, path)
}

/// The update rows as the API shows them.
pub fn to_info(row: &Update, log_path: Option<String>) -> perry_protocol::rest::UpdateInfo {
    perry_protocol::rest::UpdateInfo {
        id: row.id.clone(),
        tag: row.tag.clone(),
        state: row.state.clone(),
        reason: row.reason.clone(),
        from_server_image: row.from_server_image.clone(),
        to_server_image: row.to_server_image.clone(),
        from_workspace_image: row.from_workspace_image.clone(),
        to_workspace_image: row.to_workspace_image.clone(),
        session_id: row.session_id.clone(),
        created_at: row.created_at.clone(),
        finished_at: row.finished_at.clone(),
        log_path,
    }
}
