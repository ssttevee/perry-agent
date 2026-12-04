//! The short, isolated pi process (design-v4 section 7.1).
//!
//! The runner never asks a live session for data that needs a model switch or that depends on
//! the layers (the model list, the slash commands). [`with_session`] starts a separate
//! `pi --mode rpc --no-session`, runs one operation on it and stops it. [`TtlCache`] keeps the
//! answers for a short time.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use serde_json::Value;

use crate::backend::{AgentBackend, SessionConfig};
use crate::error::{Error, Result};
use crate::pi::{PiBackend, PiSession};

/// How long the runner keeps an answer.
pub const CACHE_TTL: Duration = Duration::from_secs(60);
/// How long one pi command can take in the short process.
const COMMAND_TIMEOUT: Duration = Duration::from_secs(20);
/// The grace time when the short process stops.
const STOP_GRACE: Duration = Duration::from_secs(2);

/// Run `op` on a short pi process, then stop the process.
///
/// `pi_bin` is the pi program. `agent_dir` is the pi agent dir (the models and the keys).
/// `cwd` is the working directory (a project can have its own `.pi` files). `extension` is the
/// bundled Perry extension that the sessions load. The short process loads it too, because it
/// registers the providers that discover their models (WI-141), and adds its commands.
pub async fn with_session<T>(
    pi_bin: &Path,
    agent_dir: &Path,
    cwd: &Path,
    extension: Option<&Path>,
    env: &std::collections::BTreeMap<String, String>,
    op: impl AsyncFnOnce(&PiSession) -> Result<T>,
) -> Result<T> {
    let mut backend = PiBackend::new(pi_bin).with_command_timeout(COMMAND_TIMEOUT);
    if let Some(extension) = extension {
        backend = backend.with_extra_args(["--extension".into(), extension.as_os_str().to_owned()]);
    }
    let mut config = SessionConfig {
        cwd: cwd.to_path_buf(),
        no_session: true,
        ..SessionConfig::default()
    };
    // The settings first: the agent dir of the runner wins.
    config.env.extend(env.clone());
    config.env.insert(
        "PI_CODING_AGENT_DIR".to_owned(),
        agent_dir.display().to_string(),
    );
    let (session, _events) = backend.start(&config).await?;
    let result = op(&session).await;
    if let Err(e) = crate::backend::AgentSession::stop(&session, STOP_GRACE).await {
        tracing::warn!(error = %e, "error while stopping the short pi process");
    }
    result
}

/// The `data` of a successful pi response, or the pi error text.
pub fn data_of(response: &Value, command: &str) -> Result<Value> {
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

struct Inner<T> {
    /// Grows at each `clear`. A query that started before a `clear` does not store its answer.
    generation: u64,
    entries: HashMap<PathBuf, (Instant, T)>,
}

/// A cache of answers for each `cwd`. Only one query runs at a time.
pub struct TtlCache<T> {
    inner: Mutex<Inner<T>>,
    /// A second caller waits and then finds the answer in the cache.
    query_lock: tokio::sync::Mutex<()>,
}

impl<T> Default for TtlCache<T> {
    fn default() -> Self {
        Self {
            inner: Mutex::new(Inner {
                generation: 0,
                entries: HashMap::new(),
            }),
            query_lock: tokio::sync::Mutex::new(()),
        }
    }
}

impl<T: Clone> TtlCache<T> {
    /// Drop all answers (the config changed).
    pub fn clear(&self) {
        let mut inner = self.inner.lock().expect("short pi cache lock");
        inner.generation += 1;
        inner.entries.clear();
    }

    /// The number of `clear` calls so far. A caller that needs an answer for the current layers
    /// reads it before and after its query: when it changed, the answer can be old.
    pub fn generation(&self) -> u64 {
        self.inner.lock().expect("short pi cache lock").generation
    }

    fn get(&self, cwd: &Path) -> Option<T> {
        let inner = self.inner.lock().expect("short pi cache lock");
        inner
            .entries
            .get(cwd)
            .filter(|(at, _)| at.elapsed() < CACHE_TTL)
            .map(|(_, value)| value.clone())
    }

    /// The answer for `cwd`: from the cache, or from `query`. Errors are not cached.
    pub async fn get_or_query(
        &self,
        cwd: &Path,
        query: impl AsyncFnOnce() -> Result<T>,
    ) -> Result<T> {
        if let Some(value) = self.get(cwd) {
            return Ok(value);
        }
        let _turn = self.query_lock.lock().await;
        if let Some(value) = self.get(cwd) {
            return Ok(value);
        }
        let generation = self.inner.lock().expect("short pi cache lock").generation;
        let value = query().await?;
        let mut inner = self.inner.lock().expect("short pi cache lock");
        if inner.generation == generation {
            inner
                .entries
                .insert(cwd.to_path_buf(), (Instant::now(), value.clone()));
        }
        Ok(value)
    }
}
