//! The model list (design-v3 section 3).
//!
//! The runner never asks a live session for its models, because `set_model` would change
//! that session. [`query`] starts a short, separate `pi --mode rpc --no-session` and stops it.
//! [`ModelCache`] keeps the answer for a short time.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use perry_protocol::ModelInfo;
use serde_json::{Value, json};

use crate::backend::{AgentBackend, AgentSession, SessionConfig};
use crate::error::{Error, Result};
use crate::pi::PiBackend;

/// How long the runner keeps an answer.
pub const CACHE_TTL: Duration = Duration::from_secs(60);
/// How long one pi command can take in the short process.
const COMMAND_TIMEOUT: Duration = Duration::from_secs(20);
/// The grace time when the short process stops.
const STOP_GRACE: Duration = Duration::from_secs(2);

/// Ask a short pi process for the models and the thinking levels of each model.
///
/// `pi_bin` is the pi program. `agent_dir` is the pi agent dir (the models and the keys).
/// `cwd` is the working directory (a project can have its own `.pi` models).
pub async fn query(pi_bin: &Path, agent_dir: &Path, cwd: &Path) -> Result<Vec<ModelInfo>> {
    let backend = PiBackend::new(pi_bin).with_command_timeout(COMMAND_TIMEOUT);
    let mut config = SessionConfig {
        cwd: cwd.to_path_buf(),
        no_session: true,
        ..SessionConfig::default()
    };
    config.env.insert(
        "PI_CODING_AGENT_DIR".to_owned(),
        agent_dir.display().to_string(),
    );
    let (session, _events) = backend.start(&config).await?;
    let result = collect(&session).await;
    if let Err(e) = session.stop(STOP_GRACE).await {
        tracing::warn!(error = %e, "error while stopping the model query process");
    }
    result
}

/// The `data` of a successful pi response, or the pi error text.
fn data_of(response: &Value, command: &str) -> Result<Value> {
    if response.get("success").and_then(Value::as_bool) == Some(true) {
        return Ok(response.get("data").cloned().unwrap_or(Value::Null));
    }
    let text = response
        .get("error")
        .and_then(Value::as_str)
        .unwrap_or("no error text");
    Err(Error::InvalidCommand(format!(
        "pi `{command}` failed: {text}"
    )))
}

async fn collect(session: &impl AgentSession) -> Result<Vec<ModelInfo>> {
    let response = session
        .send(json!({"type": "get_available_models"}))
        .await?;
    let data = data_of(&response, "get_available_models")?;
    let raw = data
        .get("models")
        .and_then(Value::as_array)
        .ok_or_else(|| Error::InvalidCommand("pi gave no `models` list".to_owned()))?;
    let mut models = Vec::with_capacity(raw.len());
    for m in raw {
        let (Some(provider), Some(id)) = (
            m.get("provider").and_then(Value::as_str),
            m.get("id").and_then(Value::as_str),
        ) else {
            continue;
        };
        let reasoning = m.get("reasoning").and_then(Value::as_bool) == Some(true);
        let thinking_levels = if reasoning {
            levels_of(session, provider, id).await?
        } else {
            vec!["off".to_owned()]
        };
        models.push(ModelInfo {
            provider: provider.to_owned(),
            id: id.to_owned(),
            name: m
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or(id)
                .to_owned(),
            reasoning,
            thinking_levels,
        });
    }
    Ok(models)
}

/// The levels of one reasoning model. The RPC applies to the current model, so the process
/// first switches to the model. A model that pi cannot switch to (for example no key) keeps
/// `["off"]`. A process failure is an error for the whole list.
async fn levels_of(session: &impl AgentSession, provider: &str, id: &str) -> Result<Vec<String>> {
    let set = session
        .send(json!({"type": "set_model", "provider": provider, "modelId": id}))
        .await?;
    if let Err(e) = data_of(&set, "set_model") {
        tracing::debug!(%provider, %id, error = %e, "model levels not available");
        return Ok(vec!["off".to_owned()]);
    }
    let response = session
        .send(json!({"type": "get_available_thinking_levels"}))
        .await?;
    let data = data_of(&response, "get_available_thinking_levels")?;
    let levels: Vec<String> = data
        .get("levels")
        .and_then(Value::as_array)
        .map(|a| {
            a.iter()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default();
    Ok(if levels.is_empty() {
        vec!["off".to_owned()]
    } else {
        levels
    })
}

#[derive(Default)]
struct Inner {
    /// Grows at each `clear`. A query that started before a `clear` does not store its answer.
    generation: u64,
    entries: HashMap<PathBuf, (Instant, Vec<ModelInfo>)>,
}

/// A cache of model lists for each `cwd`.
#[derive(Default)]
pub struct ModelCache {
    inner: Mutex<Inner>,
    /// One query at a time. A second caller waits and then finds the answer in the cache.
    query_lock: tokio::sync::Mutex<()>,
}

impl ModelCache {
    /// Drop all answers (the config changed).
    pub fn clear(&self) {
        let mut inner = self.inner.lock().expect("model cache lock");
        inner.generation += 1;
        inner.entries.clear();
    }

    fn get(&self, cwd: &Path) -> Option<Vec<ModelInfo>> {
        let inner = self.inner.lock().expect("model cache lock");
        inner
            .entries
            .get(cwd)
            .filter(|(at, _)| at.elapsed() < CACHE_TTL)
            .map(|(_, models)| models.clone())
    }

    /// The models for `cwd`: from the cache, or from a new query. Errors are not cached.
    pub async fn models(
        &self,
        pi_bin: &Path,
        agent_dir: &Path,
        cwd: &Path,
    ) -> Result<Vec<ModelInfo>> {
        if let Some(models) = self.get(cwd) {
            return Ok(models);
        }
        let _turn = self.query_lock.lock().await;
        if let Some(models) = self.get(cwd) {
            return Ok(models);
        }
        let generation = self.inner.lock().expect("model cache lock").generation;
        let models = query(pi_bin, agent_dir, cwd).await?;
        let mut inner = self.inner.lock().expect("model cache lock");
        if inner.generation == generation {
            inner
                .entries
                .insert(cwd.to_path_buf(), (Instant::now(), models.clone()));
        }
        Ok(models)
    }
}
