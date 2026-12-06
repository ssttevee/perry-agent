//! REST API, client WebSocket hub and server state (WI-010).
//!
//! Use [`router`] to get the axum router for all `/api/v1` paths of this module. The caller
//! applies the auth layer (WI-011) on the returned router. The layer must put an
//! [`crate::identity::AuthenticatedUser`] into the request extensions. A handler that needs a
//! user returns 401 when the extension is missing. So the layer can pass requests without
//! credentials, and the `/version` path stays public.
//!
//! The router has no fallback handler, so the caller can merge it with other routers.
//!
//! Modules:
//!
//! - `state`: [`AppState`], access checks, publishing, the runner event pump.
//! - `runner`: the [`RunnerClient`] trait. `fake` has a fake for tests.
//! - `hub`: WebSocket connections, subscriptions, resync order, pending UI requests.
//! - `terminals`: terminal REST endpoints, the registry and the relay.
//! - `workspaces`, `projects`, `sessions`, `marks`, `schedules`, `config`, `secrets`, `meta`, `ws`: the handlers.
//! - `mapping`: `db` rows to `perry-protocol` types.
//! - `error`, `extract`: the error body and the request extractors.

mod agent_actions;
mod attachments;
mod children;
mod config;
mod delegates;
mod dotfiles;
mod env_settings;
mod error;
mod executor_conn;
pub mod executor_hub;
mod executors;
mod extensions;
mod extract;
pub mod fake;
mod files;
mod fork;
mod git_author;
mod hub;
mod imports;
mod linked_read;
pub(crate) mod links;
pub(crate) mod mapping;
mod marks;
mod meta;
pub use meta::WebClientFlag;
mod models;
mod panel_tabs;
mod pi_parity;
mod pi_settings;
mod projects;
mod prompts;
pub mod runner;
mod schedules;
mod secrets;
pub(crate) mod sessions;
pub(crate) mod side_chats;
mod ssh_keys;
#[cfg(test)]
mod ssh_tests;
mod ssh_unlock;
mod state;
pub mod terminals;
pub(crate) mod updates;
mod users;
mod workspace_links;
mod workspaces;
mod ws;

use axum::Router;
use axum::extract::DefaultBodyLimit;
use axum::routing::{get, post};

pub use error::{ApiErr, ApiResult};
pub use executor_conn::router as executor_router;
pub use hub::HubLimits;
pub use linked_read::LinkedReadState;
pub use runner::{RunnerClient, RunnerError, RunnerEvent, RunnerRequestHandler, UnavailableRunner};
pub use state::{ApiConfig, AppState, NoopHooks, StateInner, WorkspaceHooks};

use error::ApiErr as Err_;

/// Check a slug: 1 to 64 characters of `a-z`, `0-9` and `-`. No `-` at the start or the end.
pub(crate) fn validate_slug(slug: &str) -> Result<(), Err_> {
    let ok = (1..=64).contains(&slug.len())
        && slug
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
        && !slug.starts_with('-')
        && !slug.ends_with('-');
    if ok {
        Ok(())
    } else {
        Err(Err_::bad_request(
            "slug must have 1 to 64 characters of a-z, 0-9 and -, and not start or end with -",
        ))
    }
}

/// Check a value that goes to git (a URL or a branch). It must not look like a git option.
pub(crate) fn validate_ref(field: &str, value: &str) -> Result<(), Err_> {
    if value.is_empty() || value.starts_with('-') || value.chars().any(char::is_control) {
        return Err(Err_::bad_request(format!("{field} is not valid")));
    }
    Ok(())
}

/// The largest body of `POST /sessions/{s}/prompt`, in bytes. It has room for the images.
pub const PROMPT_BODY_LIMIT: usize = 32 * 1024 * 1024;

/// The router of all REST paths and the WebSocket, under `/api/v1`.
pub fn router(state: AppState) -> Router {
    let api = Router::new()
        .route("/version", get(meta::version))
        .route("/users", get(users::search))
        .route(
            "/workspaces",
            get(workspaces::list).post(workspaces::create),
        )
        .route(
            "/workspaces/{ws}",
            get(workspaces::get)
                .patch(workspaces::update)
                .delete(workspaces::delete),
        )
        .route("/workspaces/{ws}/recreate", post(workspaces::recreate))
        .route(
            "/workspaces/{ws}/links",
            get(workspace_links::list).post(workspace_links::create),
        )
        .route(
            "/workspaces/{ws}/links/{id}",
            axum::routing::delete(workspace_links::delete),
        )
        .route(
            "/workspaces/{ws}/members",
            get(workspaces::list_members).post(workspaces::add_member),
        )
        .route(
            "/workspaces/{ws}/members/{user}",
            axum::routing::patch(workspaces::update_member).delete(workspaces::remove_member),
        )
        .route(
            "/workspaces/{ws}/projects",
            get(projects::list).post(projects::create),
        )
        .route(
            "/projects/{p}",
            get(projects::get)
                .patch(projects::update)
                .delete(projects::delete),
        )
        .route(
            "/workspaces/{ws}/sessions",
            get(sessions::list).post(sessions::create_chat),
        )
        .route(
            "/projects/{p}/initial-commit",
            post(projects::initial_commit),
        )
        .route("/projects/{p}/branches", get(projects::branches))
        .route(
            "/workspaces/{ws}/attachments",
            post(attachments::upload)
                .layer(DefaultBodyLimit::max(state.max_attachment_bytes as usize)),
        )
        .route("/projects/{p}/sessions", post(sessions::create))
        .route(
            "/sessions/{s}",
            get(sessions::get)
                .patch(sessions::update)
                .delete(sessions::delete),
        )
        .route("/workspaces/{ws}/session-marks", get(marks::list))
        .route("/workspaces/{ws}/models", get(models::list))
        .route("/workspaces/{ws}/commands", get(pi_parity::commands))
        .route("/workspaces/{ws}/extensions", get(extensions::list))
        .route("/extensions", get(extensions::global_list))
        .route("/sessions/{s}/compact", post(pi_parity::compact))
        .route("/sessions/{s}/stats", get(pi_parity::stats))
        .route("/sessions/{s}/bash", post(pi_parity::bash))
        .route("/sessions/{s}/bash/abort", post(pi_parity::bash_abort))
        .route("/sessions/{s}/queue/clear", post(pi_parity::queue_clear))
        .route("/sessions/{s}/retry/abort", post(pi_parity::retry_abort))
        .route("/sessions/{s}/export", post(pi_parity::export))
        .route("/sessions/{s}/export.html", get(pi_parity::export_html))
        .route("/sessions/{s}/reload", post(pi_parity::reload))
        .route(
            "/workspaces/{ws}/pi/settings-schema",
            get(pi_settings::schema),
        )
        .route("/workspaces/{ws}/pi/settings", get(pi_settings::values))
        .route(
            "/workspaces/{ws}/pi/provider-models",
            post(pi_settings::provider_models),
        )
        .route("/pi/settings", get(pi_settings::global_values))
        .route("/sessions/{s}/marks", axum::routing::put(marks::put))
        .route(
            "/sessions/{s}/panel-tabs",
            get(panel_tabs::get).put(panel_tabs::put),
        )
        .route("/sessions/{s}/delegates", get(delegates::list))
        .route("/sessions/{s}/children", get(children::list))
        .route("/sessions/{s}/side-chats", post(children::create_side_chat))
        .route("/sessions/{s}/fork", post(fork::fork))
        .route(
            "/workspaces/{ws}/imports",
            // The handler counts the bytes (`max_import_bytes`).
            post(imports::import).layer(DefaultBodyLimit::disable()),
        )
        .route("/sessions/{s}/prompts", get(prompts::list))
        .route("/sessions/{s}/entries", get(sessions::entries))
        .route(
            "/sessions/{s}/prompt",
            // Four images of 5 MB are about 27 MB as base64 (WI-062). The default is 2 MB.
            post(sessions::prompt).layer(DefaultBodyLimit::max(PROMPT_BODY_LIMIT)),
        )
        .route("/sessions/{s}/abort", post(sessions::abort))
        .route("/sessions/{s}/continue", post(sessions::continue_turn))
        .route("/sessions/{s}/model", post(sessions::set_model))
        .route("/sessions/{s}/ui-response", post(sessions::ui_response))
        .route("/sessions/{s}/files", get(files::list))
        .route("/sessions/{s}/files/content", get(files::content))
        .route("/sessions/{s}/changes", get(files::changes))
        .route("/sessions/{s}/changes/diff", get(files::diff))
        .route("/sessions/{s}/worktree-status", get(files::worktree_status))
        .route(
            "/sessions/{s}/terminals",
            get(terminals::list).post(terminals::create),
        )
        .route("/terminals/{t}", axum::routing::delete(terminals::close))
        .route(
            "/workspaces/{ws}/schedules",
            get(schedules::list).post(schedules::create),
        )
        .route(
            "/schedules/{id}",
            get(schedules::get)
                .patch(schedules::update)
                .delete(schedules::delete),
        )
        .route("/schedules/{id}/run", post(schedules::run_now))
        .route("/schedules/{id}/runs", get(schedules::runs))
        .route("/config/global/files", get(config::list_global))
        .route(
            "/config/global/files/{*path}",
            get(config::get_global)
                .put(config::put_global)
                .delete(config::delete_global),
        )
        .route("/config/global/dotfiles", get(dotfiles::list_global))
        .route(
            "/config/global/dotfiles/{*path}",
            get(dotfiles::get_global)
                .put(dotfiles::put_global)
                .delete(dotfiles::delete_global),
        )
        .route("/workspaces/{ws}/dotfiles", get(dotfiles::list_workspace))
        .route(
            "/workspaces/{ws}/dotfiles/{*path}",
            get(dotfiles::get_workspace)
                .put(dotfiles::put_workspace)
                .delete(dotfiles::delete_workspace),
        )
        .route(
            "/config/global/env",
            get(env_settings::get_global).put(env_settings::put_global),
        )
        .route(
            "/workspaces/{ws}/env",
            get(env_settings::get_workspace).put(env_settings::put_workspace),
        )
        .route("/config/global/secrets", get(secrets::list_global))
        .route(
            "/config/global/secrets/{name}",
            axum::routing::put(secrets::put_global).delete(secrets::delete_global),
        )
        .route("/workspaces/{ws}/config/files", get(config::list_workspace))
        .route(
            "/workspaces/{ws}/config/files/{*path}",
            get(config::get_workspace)
                .put(config::put_workspace)
                .delete(config::delete_workspace),
        )
        .route("/config/global/ssh-keys", get(ssh_keys::list_global))
        .route(
            "/config/global/ssh-keys/generate",
            post(ssh_keys::generate_global),
        )
        .route(
            "/config/global/ssh-keys/import",
            post(ssh_keys::import_global),
        )
        .route(
            "/config/global/ssh-keys/{name}",
            axum::routing::delete(ssh_keys::delete_global),
        )
        .route("/workspaces/{ws}/ssh-keys", get(ssh_keys::list_workspace))
        .route(
            "/workspaces/{ws}/ssh-keys/generate",
            post(ssh_keys::generate_workspace),
        )
        .route(
            "/workspaces/{ws}/ssh-keys/import",
            post(ssh_keys::import_workspace),
        )
        .route(
            "/workspaces/{ws}/ssh-keys/{name}",
            axum::routing::delete(ssh_keys::delete_workspace),
        )
        .route("/users/me/ssh-keys", get(ssh_keys::list_user))
        .route("/users/me/ssh-keys/generate", post(ssh_keys::generate_user))
        .route("/users/me/ssh-keys/import", post(ssh_keys::import_user))
        .route(
            "/users/me/ssh-keys/{name}",
            axum::routing::delete(ssh_keys::delete_user),
        )
        .route("/workspaces/{ws}/secrets", get(secrets::list))
        .route(
            "/workspaces/{ws}/secrets/{name}",
            get(secrets::get).put(secrets::put).delete(secrets::delete),
        )
        .route("/admin/update", post(updates::start))
        .route("/admin/updates", get(updates::list))
        .route("/admin/images/load", post(updates::load_images))
        .route("/executors", get(executors::list))
        .route("/executors/enrollments", post(executors::create_enrollment))
        .route("/executors/enroll", post(executors::enroll))
        .route(
            "/executors/{id}",
            axum::routing::patch(executors::update).delete(executors::revoke),
        )
        .route("/executors/{id}/delete", post(executors::purge))
        .route(
            "/workspaces/{ws}/executors",
            get(executors::list_for_workspace),
        )
        .route("/ws", get(ws::handler));
    Router::new().nest("/api/v1", api).with_state(state)
}
