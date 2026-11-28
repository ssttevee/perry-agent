//! The server app: all parts joined (WI-021).
//!
//! [`build`] makes the [`App`]: the router, the shared state and the background tasks. The
//! binary calls it from `main.rs`. Tests call it with their own [`WorkspaceHost`], so they
//! can run the full app with an in-process runner daemon and no Docker.
//!
//! Start order of [`build`]:
//!
//! 1. `AuthService::new` (it calls OIDC discovery in `oidc` mode).
//! 2. [`WorkspaceHost::startup`]: reconcile the runner containers with the database.
//! 3. The runner pool and the API state (the state starts the event pump).
//! 4. A background task connects to the running runners and fixes the `sessions` index
//!    ([`RunnerPool::restore`]).
//!
//! Routes:
//!
//! - `auth::router`: `/api/v1/auth/*` and `/api/v1/me`. It has its own checks.
//! - `api::router`: all other `/api/v1` paths, including `/api/v1/ws`. The whole router is
//!   behind `auth::authenticate`. Only `GET /api/v1/version` is public.
//! - Unknown paths and methods answer 404 and 405 with the JSON error body. A request without
//!   credentials gets 401 first, also for an unknown path.

mod hooks;
mod host;
mod pool;

use std::sync::Arc;

use axum::Router;
use axum::extract::{Request, State};
use axum::http::{StatusCode, header};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};

pub use hooks::RuntimeHooks;
pub use host::{HostError, RuntimeHost, WorkspaceHost};
pub use pool::{ClientTweak, RunnerConnectHook, RunnerPool};

use crate::api::{self, ApiErr, AppState};
use crate::auth::{self, AuthError, AuthService};
use crate::config::ServerConfig;
use crate::db::Db;
use crate::docker::{BollardDocker, TcpHealth, WorkspaceRuntime};

/// An error while the app starts.
#[derive(Debug, thiserror::Error)]
pub enum AppError {
    #[error("auth: {0}")]
    Auth(#[from] AuthError),
    #[error("docker: {0}")]
    Docker(String),
}

/// What the app needs from outside.
pub struct AppDeps {
    /// The runner container lifecycle.
    pub host: Arc<dyn WorkspaceHost>,
    /// A change of the runner client settings (for tests).
    pub client_tweak: Option<ClientTweak>,
    /// Work to do each time a runner connects (for example the config layer push).
    pub on_runner_connected: Option<Arc<dyn RunnerConnectHook>>,
}

impl AppDeps {
    /// The production dependencies: Docker through `bollard`.
    pub fn docker(config: &ServerConfig, db: Db) -> Result<Self, AppError> {
        let docker = BollardDocker::connect_local().map_err(|e| AppError::Docker(e.to_string()))?;
        let runtime = WorkspaceRuntime::new(
            db,
            Arc::new(docker),
            Arc::new(TcpHealth::default()),
            config.docker.clone(),
        )
        .map_err(|e| AppError::Docker(e.to_string()))?;
        Ok(Self {
            host: Arc::new(RuntimeHost::new(Arc::new(runtime))),
            client_tweak: None,
            on_runner_connected: None,
        })
    }
}

/// The running app.
pub struct App {
    /// The complete router. Serve it with `axum::serve`.
    pub router: Router,
    /// The shared state (for tests).
    pub state: AppState,
    pool: Arc<RunnerPool>,
    host: Arc<dyn WorkspaceHost>,
    restore: tokio::task::JoinHandle<()>,
}

impl App {
    /// Stop the background tasks and close the runner connections.
    /// The runner containers keep running.
    pub async fn shutdown(self) {
        self.restore.abort();
        self.pool.shutdown().await;
        self.host.shutdown().await;
    }
}

/// Make the app from the config, an open and migrated database, and the dependencies.
pub async fn build(config: &ServerConfig, db: Db, deps: AppDeps) -> Result<App, AppError> {
    let auth = AuthService::new(config.auth.clone(), &config.base_url, db.clone()).await?;

    // `None` means that the state of the runners is not known (for example Docker is not
    // reachable). The server still starts. Then it does not touch the `sessions` index,
    // because the runners can run. A runner request calls `ensure_running` again.
    let running = match deps.host.startup().await {
        Ok(running) => Some(running),
        Err(err) => {
            tracing::error!(%err, "cannot reconcile the runners at start");
            None
        }
    };

    let pool = RunnerPool::new(
        deps.host.clone(),
        db.clone(),
        deps.client_tweak,
        deps.on_runner_connected,
    );
    let hooks = Arc::new(RuntimeHooks::new(deps.host.clone(), pool.clone()));
    let state = AppState::with_hooks(db, pool.clone(), hooks, &config.api);

    let restore = {
        let pool = pool.clone();
        tokio::spawn(async move {
            if let Some(running) = running {
                pool.restore(&running).await;
            }
        })
    };

    Ok(App {
        router: router(state.clone(), auth),
        state,
        pool,
        host: deps.host,
        restore,
    })
}

/// The path that needs no credentials.
const PUBLIC_VERSION_PATH: &str = "/api/v1/version";

/// The auth layer for the API router. `GET /api/v1/version` passes without credentials.
async fn gate(State(auth): State<AuthService>, req: Request, next: Next) -> Response {
    if req.method() == axum::http::Method::GET && req.uri().path() == PUBLIC_VERSION_PATH {
        return next.run(req).await;
    }
    auth::authenticate(State(auth), req, next).await
}

/// Give a 404 or 405 without a body the JSON error body.
async fn json_errors(req: Request, next: Next) -> Response {
    let response = next.run(req).await;
    let (code, message) = match response.status() {
        StatusCode::NOT_FOUND => ("not_found", "no such path"),
        StatusCode::METHOD_NOT_ALLOWED => ("method_not_allowed", "this method is not allowed here"),
        _ => return response,
    };
    // A handler error already has a JSON body.
    if response.headers().contains_key(header::CONTENT_TYPE) {
        return response;
    }
    let mut new = ApiErr::new(response.status(), code, message).into_response();
    if let Some(allow) = response.headers().get(header::ALLOW) {
        new.headers_mut().insert(header::ALLOW, allow.clone());
    }
    new
}

/// Join the routers. See the module docs for the rules.
pub fn router(state: AppState, auth: AuthService) -> Router {
    let protected = api::router(state).layer(middleware::from_fn_with_state(auth.clone(), gate));
    Router::new()
        .merge(auth::router(auth))
        .merge(protected)
        .layer(middleware::from_fn(json_errors))
}
