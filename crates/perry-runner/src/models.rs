//! The model list (design-v3 section 3).
//!
//! The runner never asks a live session for its models, because `set_model` would change
//! that session. [`query`] starts a short, separate `pi --mode rpc --no-session` and stops it.
//! [`ModelCache`] keeps the answer for a short time.

use std::collections::BTreeMap;
use std::path::Path;

use perry_protocol::ModelInfo;
use serde_json::{Value, json};

use crate::backend::AgentSession;
use crate::error::{Error, Result};
use crate::short_pi::{TtlCache, data_of, with_session};

/// Ask a short pi process for the models and the thinking levels of each model.
///
/// `pi_bin` is the pi program. `agent_dir` is the pi agent dir (the models and the keys).
/// `cwd` is the working directory (a project can have its own `.pi` models).
pub async fn query(
    pi_bin: &Path,
    agent_dir: &Path,
    cwd: &Path,
    extension: Option<&Path>,
    env: &BTreeMap<String, String>,
) -> Result<Vec<ModelInfo>> {
    with_session(pi_bin, agent_dir, cwd, extension, env, async |session| {
        collect(session).await
    })
    .await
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
            input: m
                .get("input")
                .and_then(Value::as_array)
                .map(|a| {
                    a.iter()
                        .filter_map(Value::as_str)
                        .map(str::to_owned)
                        .collect()
                })
                .unwrap_or_default(),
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

/// A cache of model lists for each `cwd`.
#[derive(Default)]
pub struct ModelCache {
    cache: TtlCache<Vec<ModelInfo>>,
}

impl ModelCache {
    /// Drop all answers (the config changed).
    pub fn clear(&self) {
        self.cache.clear();
    }

    /// The models for `cwd`: from the cache, or from a new query. Errors are not cached.
    pub async fn models(
        &self,
        pi_bin: &Path,
        agent_dir: &Path,
        cwd: &Path,
        extension: Option<&Path>,
        env: &BTreeMap<String, String>,
    ) -> Result<Vec<ModelInfo>> {
        self.cache
            .get_or_query(cwd, async || {
                query(pi_bin, agent_dir, cwd, extension, env).await
            })
            .await
    }
}
