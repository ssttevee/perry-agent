//! The helper of the update of a server in one container (WI-125).
//!
//! The server starts a helper container from its own image. The helper runs
//! `perry-server update-container --dir <update dir> --id <update id>` and calls [`Helper::run`].
//! The helper uses the Docker API, like `deploy/update.sh` uses `docker compose`.
//!
//! Steps (each step is safe to run again, and the Docker state decides what is done):
//!
//! 1. Make the plan: the create body of the new container, from the inspect data of the old
//!    one ([`crate::docker::spec_copy`]). It goes to `<id>.plan.json` (mode 0600). A failure
//!    here changes nothing.
//! 2. Stop the old container, set its restart policy to `no`, and rename it to
//!    `<name>-pre-<id>`.
//! 3. Create the new container with the old name, connect its other networks and start it.
//! 4. Wait until it runs the new image and `/api/v1/version` answers (two good checks in a
//!    row). The limit is the timeout.
//! 5. Write the result `done` and remove the old container.
//!
//! On a failure in 2 to 4: remove the new container, put back the database copy (only when
//! the new container ran), rename the old container back, put its restart policy back, start
//! it, check it, and write the result `rolled_back`. When the old container is gone, the
//! result is `failed`.
//!
//! The files are in the update directory: `<id>.container.json` (the parameters, from the
//! server), `<id>.state`, `<id>.reason`, `<id>.log`, `<id>.result`, `<id>.plan.json`,
//! `<id>.policy.json` and `<id>.newran`. The first line of the result is `done`, `rolled_back`
//! or `failed`. The next lines are the reason. This is the format of `update.sh`.
//!
//! The helper acts on two containers only: the old container (by its full ID, which the
//! parameters have) and the container with the server name when it has the label of this
//! update. Another container with that name is never changed.

use std::path::{Path, PathBuf};
use std::time::Duration;

use async_trait::async_trait;
use bollard::models::{
    ContainerInspectResponse, ContainerStateStatusEnum, RestartPolicy, RestartPolicyNameEnum,
};
use serde::{Deserialize, Serialize};

use crate::docker::spec_copy::{self, EnvReplace, LABEL_UPDATE_SERVER, NewContainer};
use crate::docker::{DockerApi, DockerError};

/// The parameters that the server writes before it starts the helper.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Params {
    pub id: String,
    /// The name of the server container.
    pub name: String,
    /// The full ID of the old server container.
    pub old_container_id: String,
    /// The ID of the image of the old container.
    pub old_image_id: String,
    pub to_server_image: String,
    pub to_workspace_image: String,
    /// The data directory. The helper has the same mounts as the server.
    pub data_dir: String,
    /// The network on which the helper reaches the new server.
    pub network: String,
    /// The port of the server inside the container.
    pub port: u16,
    pub timeout_secs: u64,
}

impl Params {
    /// Check the values. The helper acts on what they name, so they must have a safe form.
    pub fn check(&self) -> Result<(), String> {
        let word = |v: &str| {
            !v.is_empty()
                && v.chars()
                    .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-' || c == '.')
        };
        if !word(&self.id) {
            return Err("the update id is not valid".to_owned());
        }
        if !word(&self.name) {
            return Err("the container name is not valid".to_owned());
        }
        if self.old_container_id.len() != 64
            || !self.old_container_id.chars().all(|c| c.is_ascii_hexdigit())
        {
            return Err("the container id is not valid".to_owned());
        }
        if self.network.is_empty() || self.port == 0 || self.data_dir.is_empty() {
            return Err("the network, the port and the data directory are needed".to_owned());
        }
        Ok(())
    }

    /// The name of the old container while the update runs.
    pub fn pre_name(&self) -> String {
        format!("{}-pre-{}", self.name, self.id)
    }
}

/// The path of the parameter file of an update.
pub fn params_path(dir: &Path, id: &str) -> PathBuf {
    dir.join(format!("{id}.container.json"))
}

/// The times of the helper. Tests change them.
#[derive(Debug, Clone, Copy)]
pub struct HelperTiming {
    /// The time between two checks of the new server.
    pub poll: Duration,
    /// Seconds that Docker waits for a stop before it kills the container.
    pub stop_secs: u64,
}

impl Default for HelperTiming {
    fn default() -> Self {
        Self {
            poll: Duration::from_secs(2),
            stop_secs: 30,
        }
    }
}

/// The check of the new server: one request.
#[async_trait]
pub trait Probe: Send + Sync {
    /// True when `GET url` gives a success status.
    async fn ok(&self, url: &str) -> bool;
}

/// The real probe: a plain HTTP request with a short timeout.
pub struct HttpProbe(reqwest::Client);

impl HttpProbe {
    pub fn new() -> Self {
        Self(
            reqwest::Client::builder()
                .timeout(Duration::from_secs(3))
                .build()
                .unwrap_or_default(),
        )
    }
}

impl Default for HttpProbe {
    fn default() -> Self {
        Self::new()
    }
}

#[async_trait]
impl Probe for HttpProbe {
    async fn ok(&self, url: &str) -> bool {
        matches!(self.0.get(url).send().await, Ok(r) if r.status().is_success())
    }
}

/// The result of a run.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Final {
    Done,
    RolledBack,
    Failed,
}

/// Why a step stops.
enum Fail {
    /// The update stops. Nothing changed, or nothing can be put back.
    Fatal(String),
    /// Put the old container back.
    Rollback(String),
}

pub struct Helper<'a> {
    pub docker: &'a dyn DockerApi,
    pub probe: &'a dyn Probe,
    pub dir: PathBuf,
    pub params: Params,
    pub timing: HelperTiming,
}

fn docker_err(what: &str, e: DockerError) -> String {
    format!("{what}: {e}")
}

fn trimmed_name(c: &ContainerInspectResponse) -> String {
    c.name
        .clone()
        .unwrap_or_default()
        .trim_start_matches('/')
        .to_owned()
}

fn running(c: &ContainerInspectResponse) -> bool {
    c.state.as_ref().and_then(|s| s.running).unwrap_or(false)
}

impl Helper<'_> {
    fn file(&self, ext: &str) -> PathBuf {
        self.dir.join(format!("{}.{ext}", self.params.id))
    }

    // ---- files ----

    fn log(&self, text: &str) {
        use std::io::Write;
        let line = format!(
            "{} {text}\n",
            chrono::Utc::now().format("%Y-%m-%dT%H:%M:%SZ")
        );
        if let Ok(mut f) = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(self.file("log"))
        {
            let _ = f.write_all(line.as_bytes());
        }
        println!("update {}: {text}", self.params.id);
    }

    fn write_file(&self, ext: &str, text: &str, private: bool) -> std::io::Result<()> {
        write_atomic(&self.file(ext), text, private)
    }

    fn set_state(&self, state: &str) {
        let _ = self.write_file("state", &format!("{state}\n"), false);
        self.log(&format!("state: {state}"));
    }

    fn state(&self) -> String {
        std::fs::read_to_string(self.file("state"))
            .map(|s| s.trim().to_owned())
            .unwrap_or_else(|_| "new".to_owned())
    }

    /// The result is the last file. It ends the update.
    fn write_result(&self, first: &str, reason: &str) {
        let text = format!("{first}\n{reason}\n");
        if let Err(e) = self.write_file("result", &text, false) {
            self.log(&format!("cannot write the result: {e}"));
        }
        // The plan has the environment of the server. It is not needed any more.
        let _ = std::fs::remove_file(self.file("plan.json"));
    }

    fn read_result_first(&self) -> Option<String> {
        let text = std::fs::read_to_string(self.file("result")).ok()?;
        text.lines().next().map(|l| l.trim().to_owned())
    }

    // ---- the run ----

    /// Run the update, or continue it. It returns when a result is written.
    pub async fn run(&self, resume: bool) -> Option<Final> {
        if let Some(first) = self.read_result_first() {
            self.log(&format!("the result exists already: {first}"));
            if first == "done" {
                self.remove_old().await;
            }
            return None;
        }
        if resume {
            self.log("resume");
        }
        let state = self.state();
        self.log(&format!(
            "start (state {state}): to {}",
            self.params.to_server_image
        ));
        if state == "rolling_back" {
            let reason = std::fs::read_to_string(self.file("reason"))
                .map(|s| s.trim().to_owned())
                .unwrap_or_else(|_| "the update was stopped".to_owned());
            return Some(self.rollback(&reason).await);
        }
        match self.forward().await {
            Ok(()) => Some(Final::Done),
            Err(Fail::Fatal(reason)) => {
                self.log(&reason);
                self.write_result("failed", &reason);
                self.set_state("failed");
                Some(Final::Failed)
            }
            Err(Fail::Rollback(reason)) => Some(self.rollback(&reason).await),
        }
    }

    async fn inspect(&self, name_or_id: &str) -> Result<Option<ContainerInspectResponse>, String> {
        self.docker
            .inspect_container_full(name_or_id)
            .await
            .map_err(|e| docker_err("cannot inspect a container", e))
    }

    /// The container with the server name is the new one when it has the label of this update.
    fn is_new(&self, c: &ContainerInspectResponse) -> bool {
        c.id.as_deref() != Some(self.params.old_container_id.as_str())
            && c.config
                .as_ref()
                .and_then(|c| c.labels.as_ref())
                .and_then(|l| l.get(LABEL_UPDATE_SERVER))
                .is_some_and(|v| v == &self.params.id)
    }

    /// The plan: read from the file, or made from the old container.
    async fn plan(&self, old: Option<&ContainerInspectResponse>) -> Result<NewContainer, String> {
        if let Ok(text) = std::fs::read_to_string(self.file("plan.json")) {
            return serde_json::from_str(&text)
                .map_err(|e| format!("the plan file is not valid: {e}"));
        }
        let old = old.ok_or("the old container is gone and there is no plan")?;
        let old_image = old.image.clone().unwrap_or_default();
        let old_config = self
            .docker
            .inspect_image_full(&old_image)
            .await
            .map_err(|e| docker_err("cannot inspect the old image", e))?
            .ok_or("the image of the old container is not present")?
            .config
            .unwrap_or_default();
        let replace = EnvReplace {
            workspace_image: Some(self.params.to_workspace_image.clone()),
            server_image: Some(self.params.to_server_image.clone()),
        };
        let plan = spec_copy::build(
            old,
            &old_config,
            &self.params.to_server_image,
            &self.params.id,
            &replace,
        )?;
        let text = serde_json::to_string(&plan).map_err(|e| e.to_string())?;
        self.write_file("plan.json", &text, true)
            .map_err(|e| format!("cannot write the plan: {e}"))?;
        Ok(plan)
    }

    async fn forward(&self) -> Result<(), Fail> {
        let p = &self.params;
        let old = self
            .inspect(&p.old_container_id)
            .await
            .map_err(Fail::Fatal)?;
        let mut swapped = false;
        match &old {
            Some(o) => {
                if o.id.as_deref() != Some(p.old_container_id.as_str()) {
                    return Err(Fail::Fatal(
                        "the old container has another id than the update expected".to_owned(),
                    ));
                }
                let name_now = trimmed_name(o);
                if name_now == p.name {
                    if o.image.as_deref() != Some(p.old_image_id.as_str()) {
                        return Err(Fail::Fatal(
                            "the server container has another image than the update expected. Nothing changed."
                                .to_owned(),
                        ));
                    }
                } else if name_now == p.pre_name() {
                    swapped = true;
                    // Someone started the old container again (a server start after a stop of
                    // the helper). It must not run beside the new one.
                    if running(o) {
                        self.log("the old container runs again; stop it");
                        self.docker
                            .stop_container(&p.old_container_id, self.timing.stop_secs)
                            .await
                            .map_err(|e| {
                                Fail::Rollback(docker_err("cannot stop the old container", e))
                            })?;
                    }
                } else {
                    return Err(Fail::Fatal(format!(
                        "the old container has the unexpected name {name_now}"
                    )));
                }
            }
            None => {
                let named = self.inspect(&p.name).await.map_err(Fail::Fatal)?;
                if !named.as_ref().is_some_and(|n| self.is_new(n)) {
                    return Err(Fail::Fatal(
                        "the old container is gone, and there is no new container".to_owned(),
                    ));
                }
                swapped = true;
            }
        }
        // 1. The plan. A failure here changes nothing (when the swap did not start).
        let plan = match self.plan(old.as_ref()).await {
            Ok(plan) => plan,
            Err(reason) if !swapped => {
                return Err(Fail::Fatal(format!(
                    "cannot copy the settings of the container: {reason}. Nothing changed."
                )));
            }
            Err(reason) => return Err(Fail::Rollback(reason)),
        };
        // The new image must be here, and its ID is what the new container must run.
        let new_image_id = self
            .docker
            .inspect_image_full(&p.to_server_image)
            .await
            .map_err(|e| docker_err("cannot inspect the new image", e))
            .and_then(|i| {
                i.and_then(|i| i.id)
                    .ok_or_else(|| "the new image is not present".to_owned())
            })
            .map_err(|e| {
                if swapped {
                    Fail::Rollback(e)
                } else {
                    Fail::Fatal(format!("{e}. Nothing changed."))
                }
            })?;
        // 2. Swap: stop, rename.
        if !swapped {
            self.stop_and_rename(old.as_ref()).await?;
        }
        // 3. The new container.
        let new_id = self.create_new(&plan).await?;
        // The marker says that the new server can have changed the database. Without it a
        // rollback would not put the database copy back, so a failed write stops here.
        self.write_file("newran", "1\n", false).map_err(|e| {
            Fail::Rollback(format!(
                "cannot write the marker file of the new server: {e}"
            ))
        })?;
        self.docker
            .start_container(&new_id)
            .await
            .map_err(|e| Fail::Rollback(docker_err("cannot start the new container", e)))?;
        self.set_state("started");
        // 4. Check.
        self.wait_healthy(&new_id, &new_image_id, true)
            .await
            .map_err(Fail::Rollback)?;
        self.set_state("healthy");
        // 5. The result, then the old container.
        self.write_result("done", "");
        self.set_state("done");
        self.log("the update is done");
        self.remove_old().await;
        Ok(())
    }

    async fn stop_and_rename(&self, old: Option<&ContainerInspectResponse>) -> Result<(), Fail> {
        let p = &self.params;
        let old = old.ok_or_else(|| Fail::Fatal("the old container is gone".to_owned()))?;
        // The restart policy goes to a file first, so that a rollback can put it back.
        if !self.file("policy.json").exists() {
            let policy = old
                .host_config
                .as_ref()
                .and_then(|h| h.restart_policy.clone())
                .unwrap_or_default();
            let text = serde_json::to_string(&policy).unwrap_or_default();
            self.write_file("policy.json", &text, false)
                .map_err(|e| Fail::Fatal(format!("cannot write the policy file: {e}")))?;
        }
        self.log("stop the old container");
        self.docker
            .stop_container(&p.old_container_id, self.timing.stop_secs)
            .await
            .map_err(|e| Fail::Rollback(docker_err("cannot stop the old container", e)))?;
        match self.inspect(&p.old_container_id).await {
            Ok(Some(c)) if running(&c) => {
                return Err(Fail::Rollback(
                    "the old container is still running after the stop".to_owned(),
                ));
            }
            Ok(_) => {}
            Err(e) => return Err(Fail::Rollback(e)),
        }
        self.set_state("stopped");
        let no = RestartPolicy {
            name: Some(RestartPolicyNameEnum::NO),
            maximum_retry_count: None,
        };
        if let Err(e) = self
            .docker
            .set_restart_policy(&p.old_container_id, no)
            .await
        {
            // Not fatal: the old container is stopped, and it is removed or put back soon.
            self.log(&format!("warning: cannot change the restart policy: {e}"));
        }
        self.docker
            .rename_container(&p.old_container_id, &p.pre_name())
            .await
            .map_err(|e| Fail::Rollback(docker_err("cannot rename the old container", e)))?;
        self.set_state("renamed");
        Ok(())
    }

    /// Make the new container, or find the one that an earlier run made. Returns its ID.
    async fn create_new(&self, plan: &NewContainer) -> Result<String, Fail> {
        let p = &self.params;
        let named = self.inspect(&p.name).await.map_err(Fail::Rollback)?;
        let id = match named {
            Some(n) if self.is_new(&n) => {
                self.log("the new container exists already");
                n.id.unwrap_or_default()
            }
            Some(_) => {
                return Err(Fail::Rollback(format!(
                    "another container has the name {}",
                    p.name
                )));
            }
            None => {
                self.log("create the new container");
                self.docker
                    .create_container_body(&p.name, plan.body.clone())
                    .await
                    .map_err(|e| Fail::Rollback(docker_err("cannot create the new container", e)))?
            }
        };
        // The other networks. A network that the container has already is skipped.
        let current = self
            .inspect(&id)
            .await
            .map_err(Fail::Rollback)?
            .and_then(|c| c.network_settings)
            .and_then(|n| n.networks)
            .unwrap_or_default();
        for (network, endpoint) in &plan.extra_networks {
            if current.contains_key(network) {
                continue;
            }
            self.docker
                .connect_to_network_with(&id, network, endpoint.clone())
                .await
                .map_err(|e| {
                    Fail::Rollback(docker_err(
                        &format!("cannot connect the new container to {network}"),
                        e,
                    ))
                })?;
        }
        self.set_state("created");
        Ok(id)
    }

    /// Wait until the container `id` runs the image `image_id` and answers. Two checks in a
    /// row. The container must have an address on the network of the helper. With
    /// `check_restarts`, a container that restarted three times fails at once.
    async fn wait_healthy(
        &self,
        id: &str,
        image_id: &str,
        check_restarts: bool,
    ) -> Result<(), String> {
        let p = &self.params;
        let poll = self.timing.poll.max(Duration::from_millis(1));
        let tries = (Duration::from_secs(p.timeout_secs).as_millis() / poll.as_millis()).max(1);
        let mut good = 0u32;
        for _ in 0..tries {
            match self.inspect(id).await {
                Ok(Some(c)) => {
                    let state = c.state.clone().unwrap_or_default();
                    let restarting = state.restarting.unwrap_or(false);
                    if !state.running.unwrap_or(false)
                        && !restarting
                        && matches!(
                            state.status,
                            Some(ContainerStateStatusEnum::EXITED | ContainerStateStatusEnum::DEAD)
                        )
                    {
                        return Err(format!(
                            "the container stopped with the exit code {}",
                            state.exit_code.unwrap_or_default()
                        ));
                    }
                    if check_restarts && c.restart_count.unwrap_or(0) >= 3 {
                        return Err("the container restarts again and again".to_owned());
                    }
                    let ip = c
                        .network_settings
                        .as_ref()
                        .and_then(|n| n.networks.as_ref())
                        .and_then(|n| n.get(&p.network))
                        .and_then(|e| e.ip_address.clone())
                        .filter(|a| !a.is_empty());
                    let same_image = c.image.as_deref() == Some(image_id);
                    match ip {
                        Some(ip)
                            if state.running.unwrap_or(false)
                                && !restarting
                                && same_image
                                && self
                                    .probe
                                    .ok(&format!("http://{ip}:{}/api/v1/version", p.port))
                                    .await =>
                        {
                            good += 1;
                            if good >= 2 {
                                return Ok(());
                            }
                        }
                        _ => good = 0,
                    }
                }
                Ok(None) => return Err("the container is gone".to_owned()),
                Err(_) => good = 0,
            }
            tokio::time::sleep(poll).await;
        }
        Err(format!(
            "the server did not run and answer in {} seconds",
            p.timeout_secs
        ))
    }

    /// Remove the old container (it is stopped and has the temporary name). A failure is a
    /// warning only.
    async fn remove_old(&self) {
        let p = &self.params;
        match self.inspect(&p.old_container_id).await {
            Ok(Some(c))
                if c.id.as_deref() == Some(p.old_container_id.as_str())
                    && trimmed_name(&c) == p.pre_name() =>
            {
                match self.docker.remove_container(&p.old_container_id).await {
                    Ok(()) => self.log("the old container is removed"),
                    Err(e) => self.log(&format!("warning: cannot remove the old container: {e}")),
                }
            }
            _ => {}
        }
    }

    // ---- rollback ----

    async fn rollback(&self, reason: &str) -> Final {
        let p = &self.params;
        let _ = self.write_file("reason", &format!("{reason}\n"), false);
        self.set_state("rolling_back");
        self.log(&format!("roll back: {reason}"));
        // 1. The new container must be gone before the database is replaced.
        match self.inspect(&p.name).await {
            Ok(Some(n)) if self.is_new(&n) => {
                let id = n.id.clone().unwrap_or_default();
                self.log("stop and remove the new container");
                let _ = self.docker.stop_container(&id, self.timing.stop_secs).await;
                if matches!(self.inspect(&id).await, Ok(Some(c)) if running(&c)) {
                    let _ = self.docker.kill_container(&id).await;
                }
                if matches!(self.inspect(&id).await, Ok(Some(c)) if running(&c)) {
                    return self.failed(
                        reason,
                        "the new server cannot be stopped, so the database was not restored",
                    );
                }
                if let Err(e) = self.docker.remove_container(&id).await
                    && !matches!(e, DockerError::NotFound)
                {
                    return self.failed(
                        reason,
                        &format!("the new container cannot be removed ({e})"),
                    );
                }
            }
            Ok(Some(n)) if n.id.as_deref() != Some(p.old_container_id.as_str()) => {
                self.log("another container has the server name; it is not changed");
            }
            Ok(_) => {}
            Err(e) => return self.failed(reason, &e),
        }
        // 2. The database, only when the new server ran.
        let mut note = String::new();
        if self.file("newran").exists() {
            match self.restore_database() {
                Ok(()) => {
                    let _ = std::fs::remove_file(self.file("newran"));
                    self.log("the database copy is back");
                }
                Err(e) => {
                    self.log(&format!("warning: the database was not restored: {e}"));
                    note = " (the database copy was not restored)".to_owned();
                }
            }
        }
        // 3. The old container.
        let old = match self.inspect(&p.old_container_id).await {
            Ok(Some(c)) if c.id.as_deref() == Some(p.old_container_id.as_str()) => c,
            Ok(_) => {
                return self.failed(reason, &format!("the old container is gone{note}"));
            }
            Err(e) => return self.failed(reason, &format!("{e}{note}")),
        };
        if trimmed_name(&old) != p.name
            && let Err(e) = self
                .docker
                .rename_container(&p.old_container_id, &p.name)
                .await
        {
            return self.failed(
                reason,
                &format!("the old container cannot get its name back ({e}){note}"),
            );
        }
        if let Ok(text) = std::fs::read_to_string(self.file("policy.json"))
            && let Ok(policy) = serde_json::from_str::<RestartPolicy>(&text)
            && let Err(e) = self
                .docker
                .set_restart_policy(&p.old_container_id, policy)
                .await
        {
            self.log(&format!("warning: cannot put the restart policy back: {e}"));
        }
        if let Err(e) = self.docker.start_container(&p.old_container_id).await {
            return self.failed(reason, &format!("the old server did not start ({e}){note}"));
        }
        if let Err(e) = self
            .wait_healthy(&p.old_container_id, &p.old_image_id, false)
            .await
        {
            return self.failed(
                reason,
                &format!("the old server does not answer ({e}){note}"),
            );
        }
        self.write_result("rolled_back", &format!("{reason}{note}"));
        self.set_state("rolled_back");
        self.log("the rollback is done");
        Final::RolledBack
    }

    fn failed(&self, reason: &str, why: &str) -> Final {
        let text = format!("{reason}. The rollback failed: {why}");
        self.log(&text);
        self.write_result("failed", &text);
        self.set_state("failed");
        Final::Failed
    }

    /// Put the database copy in place of the database. The server is stopped. The files of the
    /// write-ahead log belong to the old database and are removed.
    fn restore_database(&self) -> Result<(), String> {
        let dir = Path::new(&self.params.data_dir);
        let backup = dir.join(format!("perry.db.pre-{}", self.params.id));
        if !backup.is_file() {
            return Err(format!("{} does not exist", backup.display()));
        }
        let tmp = dir.join("perry.db.restore");
        std::fs::copy(&backup, &tmp).map_err(|e| e.to_string())?;
        std::fs::File::open(&tmp)
            .and_then(|f| f.sync_all())
            .map_err(|e| e.to_string())?;
        for ext in ["perry.db-wal", "perry.db-shm"] {
            match std::fs::remove_file(dir.join(ext)) {
                Ok(()) => {}
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(e) => return Err(format!("cannot remove {ext}: {e}")),
            }
        }
        std::fs::rename(&tmp, dir.join("perry.db")).map_err(|e| e.to_string())
    }
}

/// Write a file in one step: a temporary file, then a move.
fn write_atomic(path: &Path, text: &str, private: bool) -> std::io::Result<()> {
    use std::io::Write;
    let tmp = path.with_extension("tmp");
    let mut options = std::fs::OpenOptions::new();
    options.create(true).write(true).truncate(true);
    #[cfg(unix)]
    if private {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    #[cfg(not(unix))]
    let _ = private;
    let mut file = options.open(&tmp)?;
    file.write_all(text.as_bytes())?;
    file.sync_all()?;
    drop(file);
    std::fs::rename(&tmp, path)
}

/// Write the parameter file for the helper.
pub fn write_params(dir: &Path, params: &Params) -> std::io::Result<()> {
    let text = serde_json::to_string_pretty(params).map_err(std::io::Error::other)?;
    write_atomic(&params_path(dir, &params.id), &text, false)
}

/// The entry point of `perry-server update-container`. Returns the exit code: 0 when the
/// update has a result, 1 when it has none.
pub async fn run_helper(dir: &Path, id: &str, resume: bool) -> anyhow::Result<i32> {
    use anyhow::Context;
    let valid_id = !id.is_empty()
        && id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-');
    anyhow::ensure!(valid_id, "the update id is not valid");
    let path = params_path(dir, id);
    let text = std::fs::read_to_string(&path)
        .with_context(|| format!("cannot read {}", path.display()))?;
    let params: Params = serde_json::from_str(&text).context("the parameter file is not valid")?;
    anyhow::ensure!(params.id == id, "the parameter file is for another update");
    params.check().map_err(anyhow::Error::msg)?;
    let docker = crate::docker::BollardDocker::connect_local().context("cannot set up Docker")?;
    let helper = Helper {
        docker: &docker,
        probe: &HttpProbe::new(),
        dir: dir.to_path_buf(),
        params,
        timing: HelperTiming::default(),
    };
    let outcome = helper.run(resume).await;
    let has_result = helper.read_result_first().is_some();
    tracing::info!(?outcome, has_result, "the helper ends");
    Ok(if has_result { 0 } else { 1 })
}
