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
//! 5. The scheduler starts when step 4 is done (`[scheduler]`, design section 12).
//!
//! The config push: each time a runner connects, the pool pushes the config layers and the
//! secrets (`layers::push_workspace`) before a request starts work on that connection.
//!
//! Routes:
//!
//! - `auth::router`: `/api/v1/auth/*` and `/api/v1/me`. It has its own checks.
//! - `api::router`: all other `/api/v1` paths, including `/api/v1/ws`. The whole router is
//!   behind `auth::authenticate`. Only `GET /api/v1/version` is public.
//! - The proxy (`[proxy] base_domain`): `GET /api/v1/proxy/authorize` is in the router that
//!   is behind the auth layer. `proxy::dispatch` is the outermost layer. It answers all
//!   requests for proxy hosts itself. These requests never reach the auth layer. All other
//!   requests pass on. Serve the router with `into_make_service_with_connect_info`.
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
pub use host::{HostError, RuntimeHost, StopListener, WorkspaceHost};
pub use pool::{
    ChainHook, ClientTweak, DriftOutcome, PushLayersHook, READY_TIMEOUT, RunnerConnectHook,
    RunnerPool,
};

use crate::api::{self, ApiErr, AppState};
use crate::auth::{self, AuthError, AuthService};
use crate::config::ServerConfig;
use crate::db::Db;
use crate::docker::{BollardDocker, TcpHealth, WorkspaceRuntime};
use crate::proxy::{self, DockerResolver, ProxyDeps, ProxyError, ProxyService, UpstreamResolver};
use crate::scheduler::{self, SchedulerHandle};
use crate::web::{self, WebError};

/// An error while the app starts.
#[derive(Debug, thiserror::Error)]
pub enum AppError {
    #[error("auth: {0}")]
    Auth(#[from] AuthError),
    #[error("docker: {0}")]
    Docker(String),
    #[error("proxy: {0}")]
    Proxy(#[from] ProxyError),
    #[error("web: {0}")]
    Web(#[from] WebError),
    #[error("proxy.base_domain is set, but the app has no upstream resolver for the proxy")]
    ProxyResolverMissing,
}

/// What the app needs from outside.
pub struct AppDeps {
    /// The runner container lifecycle.
    pub host: Arc<dyn WorkspaceHost>,
    /// A change of the runner client settings (for tests).
    pub client_tweak: Option<ClientTweak>,
    /// Work to do each time a runner connects. It runs after the config push, which the app
    /// always does ([`PushLayersHook`]).
    pub on_runner_connected: Option<Arc<dyn RunnerConnectHook>>,
    /// Where the proxy connects for a workspace port. Needed when `proxy.base_domain` is set.
    pub proxy_resolver: Option<Arc<dyn UpstreamResolver>>,
}

impl AppDeps {
    /// The production dependencies: Docker through `bollard`.
    pub fn docker(config: &ServerConfig, db: Db) -> Result<Self, AppError> {
        let docker = BollardDocker::connect_local().map_err(|e| AppError::Docker(e.to_string()))?;
        let runtime = Arc::new(
            WorkspaceRuntime::new(
                db,
                Arc::new(docker),
                Arc::new(TcpHealth::default()),
                config.docker.clone(),
            )
            .map_err(|e| AppError::Docker(e.to_string()))?,
        );
        Ok(Self {
            host: Arc::new(RuntimeHost::new(runtime.clone())),
            client_tweak: None,
            on_runner_connected: None,
            proxy_resolver: Some(Arc::new(DockerResolver::new(runtime))),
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
    /// The periodic check of the runner images (`docker.image_check_interval_secs`).
    image_check: Option<tokio::task::JoinHandle<()>>,
    scheduler: SchedulerHandle,
}

impl App {
    /// The runner pool (for tests).
    pub fn pool(&self) -> &Arc<RunnerPool> {
        &self.pool
    }

    /// Turn on the self-update (WI-114): find the settings of the stack, make the manager and
    /// finish an update that the last server process left open. A server that cannot update
    /// itself (no Compose stack) still serves the API and answers `501` for an update.
    pub async fn enable_self_update(
        &self,
        docker: Arc<dyn crate::docker::DockerApi>,
        config: &ServerConfig,
    ) {
        let hostname = std::env::var("HOSTNAME").ok().filter(|h| !h.is_empty());
        let own = match hostname {
            Some(name) => docker.inspect_container(&name).await.ok().flatten(),
            None => None,
        };
        let settings = crate::update::UpdateSettings::detect(
            &|name| std::env::var(name).ok(),
            own.as_ref(),
            config,
        );
        if let Err(reason) = &settings {
            tracing::info!(%reason, "the self-update is not available");
        }
        let rollout = Arc::new(crate::update::StateRollout::new(
            &self.state,
            self.pool.clone(),
        ));
        let manager = crate::update::UpdateManager::new(
            self.state.db.clone(),
            docker,
            self.host.clone(),
            rollout,
            settings,
            config.docker.workspace_image.clone(),
            Default::default(),
        );
        manager.apply_default_image().await;
        if self.state.updates.set(manager.clone()).is_ok() {
            tokio::spawn(async move { manager.recover().await });
        }
    }

    /// Stop the background tasks and close the runner connections.
    /// The runner containers keep running.
    pub async fn shutdown(self) {
        // The scheduler first: it must not start a run on a closed pool.
        self.scheduler.stop(SCHEDULER_STOP_GRACE).await;
        self.restore.abort();
        if let Some(check) = &self.image_check {
            check.abort();
        }
        self.pool.shutdown().await;
        self.host.shutdown().await;
    }
}

/// How long a shutdown waits for the step of the scheduler that is in progress.
const SCHEDULER_STOP_GRACE: std::time::Duration = std::time::Duration::from_secs(5);

/// Make the app from the config, an open and migrated database, and the dependencies.
pub async fn build(config: &ServerConfig, db: Db, deps: AppDeps) -> Result<App, AppError> {
    // Check the cheap config first, before the auth discovery and the background tasks.
    let web = web::prepare(&config.web)?;
    let auth = AuthService::new_with_client_origins(
        config.auth.clone(),
        &config.base_url,
        db.clone(),
        config.web.trusted_client_origins.clone(),
    )
    .await?;
    let proxy = match deps.proxy_resolver {
        Some(resolver) => ProxyService::new(ProxyDeps {
            db: db.clone(),
            resolver,
            config: config.proxy.clone(),
            base_url: config.base_url.clone(),
            session_cookie_name: config.auth.cookie_name.clone(),
        })?,
        None if config.proxy.base_domain.is_some() => return Err(AppError::ProxyResolverMissing),
        None => None,
    };

    let push: Arc<dyn RunnerConnectHook> = Arc::new(PushLayersHook::new(db.clone()));
    let on_connect: Arc<dyn RunnerConnectHook> = match deps.on_runner_connected {
        Some(extra) => Arc::new(ChainHook(vec![push, extra])),
        None => push,
    };
    let pool = RunnerPool::with_hold_max_quiet(
        deps.host.clone(),
        db.clone(),
        deps.client_tweak,
        Some(on_connect),
        std::time::Duration::from_secs(config.docker.session_guard_max_quiet_secs.max(1)),
    );
    {
        // An idle stop of a runner: the pool drops its connection (weak: no cycle).
        let pool = Arc::downgrade(&pool);
        deps.host.set_stop_listener(Arc::new(move |id: String| {
            let Some(pool) = pool.upgrade() else { return };
            let Ok(ws) = id.parse() else { return };
            tokio::spawn(async move { pool.runner_stopped(ws).await });
        }));
    }

    // `None` means that the state of the runners is not known (for example Docker is not
    // reachable). The server still starts. Then it does not touch the `sessions` index,
    // because the runners can run. A runner request calls `ensure_running` again.
    // The workspace image of the newest finished update is the instance default (WI-114).
    match db.latest_done_update().await {
        Ok(Some(update)) => deps
            .host
            .set_default_workspace_image(&update.to_workspace_image),
        Ok(None) => {}
        Err(err) => tracing::warn!(%err, "cannot read the updates at start"),
    }
    let running = match deps.host.startup().await {
        Ok(running) => Some(running),
        Err(err) => {
            tracing::error!(%err, "cannot reconcile the runners at start");
            None
        }
    };

    let hooks = Arc::new(RuntimeHooks::new(deps.host.clone(), pool.clone()));
    let mut api_config = config.api.clone();
    if api_config.public_url.is_empty() {
        api_config.public_url = config.base_url.clone();
    }
    // A non-empty environment value replaces the config value.
    for (name, slot) in [
        ("PERRY_EXECUTOR_CA_URL", &mut api_config.executor_ca_url),
        ("PERRY_EXECUTOR_CA_FILE", &mut api_config.executor_ca_file),
    ] {
        if let Ok(value) = std::env::var(name)
            && !value.trim().is_empty()
        {
            *slot = Some(value);
        }
    }
    let state = AppState::with_hooks(db, pool.clone(), hooks, &api_config);
    pool.set_request_handler(state.request_handler());

    let (restored_tx, restored_rx) = tokio::sync::oneshot::channel::<()>();
    // The image check waits until the restore and the continues are done.
    pool.set_restoring(true);
    let restore = {
        let pool = pool.clone();
        let state = state.clone();
        tokio::spawn(async move {
            if let Some(running) = running {
                pool.restore(&running).await;
                // A loss that an earlier server process recorded, or that the restore just
                // found, waits for a continue. This starts the runner of the workspace.
                crate::api::sessions::continue_all(&state).await;
            }
            pool.set_restoring(false);
            let _ = restored_tx.send(());
        })
    };
    // The scheduler starts after the restore, so that it does not start a session on an index
    // that the restore is still fixing. If the restore is cut off, it starts at once.
    let scheduler = scheduler::start(state.clone(), &config.scheduler, async move {
        let _ = restored_rx.await;
    });

    let image_check = (config.docker.image_check_interval_secs > 0).then(|| {
        pool.spawn_image_check(std::time::Duration::from_secs(
            config.docker.image_check_interval_secs,
        ))
    });

    Ok(App {
        router: router(state.clone(), auth, proxy, web),
        state,
        pool,
        host: deps.host,
        restore,
        image_check,
        scheduler,
    })
}

/// The path that needs no credentials.
const PUBLIC_VERSION_PATH: &str = "/api/v1/version";

/// The enrollment of an executor needs no session: its one-time token is the credential
/// (WI-088).
const PUBLIC_ENROLL_PATH: &str = "/api/v1/executors/enroll";

/// The auth layer for the API router. `GET /api/v1/version` and `POST /api/v1/executors/enroll`
/// pass without credentials.
async fn gate(State(auth): State<AuthService>, req: Request, next: Next) -> Response {
    if req.method() == axum::http::Method::GET && req.uri().path() == PUBLIC_VERSION_PATH {
        return next.run(req).await;
    }
    if req.method() == axum::http::Method::POST && req.uri().path() == PUBLIC_ENROLL_PATH {
        return next.run(req).await;
    }
    auth::authenticate(State(auth), req, next).await
}

/// The auth layer for the unknown `/api/...` paths, which reach the web fall back. They get the
/// same gate as the API routes (an anonymous request gets 401). Other paths pass on.
async fn api_gate(State(auth): State<AuthService>, req: Request, next: Next) -> Response {
    if web::is_api_path(req.uri().path()) {
        return gate(State(auth), req, next).await;
    }
    next.run(req).await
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
///
/// Layer order, from the outside in: the proxy (`proxy::dispatch`), the JSON errors, then the
/// routes. The proxy is outside the auth layer, so a proxy host never meets it. The grant
/// route of the proxy is inside the auth layer. The web files are the fall back: they answer
/// the paths that no route has, except `/api/...` (see `web`).
pub fn router(
    state: AppState,
    auth: AuthService,
    proxy: Option<ProxyService>,
    web: web::Web,
) -> Router {
    let auth_for_cors = auth.clone();
    let executor = api::executor_router(state.clone());
    let mut api = api::router(state);
    if let Some(proxy) = &proxy {
        api = api.merge(proxy.authorize_router());
    }
    // The executor WebSocket has no user session. The signature of the executor is the
    // credential (see `api::executor_conn`).
    let web_client = web.is_enabled();
    let protected = api
        .layer(middleware::from_fn_with_state(auth.clone(), gate))
        .layer(axum::Extension(api::WebClientFlag(web_client)));
    let router = Router::new()
        .merge(auth::router(auth.clone()))
        .merge(executor)
        .merge(protected)
        .fallback_service(
            web::router(web, auth.clone()).layer(middleware::from_fn_with_state(auth, api_gate)),
        )
        .layer(middleware::from_fn(json_errors))
        .layer(middleware::from_fn_with_state(auth_for_cors, auth::cors));
    match proxy {
        Some(proxy) => router.layer(middleware::from_fn_with_state(proxy, proxy::dispatch)),
        None => router,
    }
}
