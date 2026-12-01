#![cfg_attr(
    all(target_os = "windows", not(debug_assertions)),
    windows_subsystem = "windows"
)]
//! The Perry desktop app. It starts a tokio runtime for the client core, opens the local
//! cache and the credential store, and runs the `perry-ui` views with GPUI.
//!
//! Settings by environment variable (for development and tests):
//!
//! - `PERRY_DATA_DIR`: the directory for the cache. The default is the OS data directory.
//! - `PERRY_CREDENTIALS=memory`: keep tokens in memory only. The OS keychain is not used.
//! - `PERRY_SMOKE_EXIT_MS`: quit the app after this many milliseconds. For a smoke test.
//! - `RUST_LOG`: log filter. The app never logs tokens.
//!
//! The app writes its log to `desktop.log` in the data directory (and to stderr when stderr
//! is a terminal). The log moves to `desktop.log.1` at start when it is bigger than 5 MiB.

mod host;
mod logging;
mod settings;

use anyhow::{Context as _, Result};
use perry_client_core::{
    ClientStore, CredentialStore, KeyringCredentials, MemoryCredentials, Options, SqliteCache,
};
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

const KEYCHAIN_SERVICE: &str = "perry-desktop";

fn data_dir() -> Result<PathBuf> {
    let dir = match std::env::var_os("PERRY_DATA_DIR") {
        Some(dir) => PathBuf::from(dir),
        None => directories::ProjectDirs::from("dev", "perry", "Perry")
            .context("no home directory")?
            .data_dir()
            .to_path_buf(),
    };
    std::fs::create_dir_all(&dir).with_context(|| format!("cannot create {}", dir.display()))?;
    Ok(dir)
}

fn main() {
    // A release app on Windows has no console. Write a start error to the log, too.
    if let Err(e) = run() {
        tracing::error!("Perry desktop stops: {e:#}");
        eprintln!("Perry desktop stops: {e:#}");
        std::process::exit(1);
    }
}

fn run() -> Result<()> {
    let dir = data_dir()?;
    logging::init(&dir);
    tracing::info!(
        "Perry desktop {} starts, data directory {}",
        env!("CARGO_PKG_VERSION"),
        dir.display()
    );

    // The client core needs a tokio runtime. The UI thread enters it, so the futures that the
    // views start on the GPUI executor can use the network and timers of the runtime.
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .thread_name("perry-client")
        .enable_all()
        .build()
        .context("cannot start the tokio runtime")?;
    let _enter = runtime.enter();

    let cache =
        Arc::new(SqliteCache::open(dir.join("client.db")).context("cannot open the cache")?);
    let credentials: Arc<dyn CredentialStore> =
        if std::env::var("PERRY_CREDENTIALS").is_ok_and(|v| v == "memory") {
            tracing::warn!("tokens are kept in memory only");
            Arc::new(MemoryCredentials::new())
        } else {
            Arc::new(KeyringCredentials::new(KEYCHAIN_SERVICE))
        };
    let store = ClientStore::new(cache.clone(), credentials, Options::default())
        .context("cannot start the client store")?;

    let smoke_exit = std::env::var("PERRY_SMOKE_EXIT_MS")
        .ok()
        .and_then(|v| v.parse::<u64>().ok());
    let app_store = store.clone();
    gpui_platform::application()
        .with_assets(perry_ui::assets::Assets)
        .run(move |cx| {
            if !perry_ui::views::install(
                Rc::new(host::DesktopHost {
                    cache: cache.clone(),
                }),
                cx,
            ) {
                cx.quit();
                return;
            }
            cx.on_window_closed(|cx, _| {
                if cx.windows().is_empty() {
                    cx.quit();
                }
            })
            .detach();
            let quit_store = app_store.clone();
            cx.on_app_quit(move |_| {
                quit_store.shutdown();
                async {}
            })
            .detach();
            if let Err(e) = perry_ui::views::open_main_window(app_store, cx) {
                tracing::error!("cannot open the window: {e:#}");
                cx.quit();
                return;
            }
            if let Some(ms) = smoke_exit {
                cx.spawn(async move |cx| {
                    cx.background_executor()
                        .timer(Duration::from_millis(ms))
                        .await;
                    cx.update(|cx| cx.quit());
                })
                .detach();
            }
        });
    store.shutdown();
    runtime.shutdown_timeout(Duration::from_secs(2));
    Ok(())
}
