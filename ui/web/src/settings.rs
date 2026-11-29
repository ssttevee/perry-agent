//! The web backend of the local settings: `localStorage`.
//!
//! Every call can fail: the page can have no window, the browser can block the storage (a
//! private window or a site setting), and a write can fail when the quota is full. The backend
//! hides all of these errors. A read then gives `None` and the typed store uses the default.

use perry_ui::model::local_settings::LocalSettingsBackend;

/// The prefix of all keys, so that they do not clash with other data of the origin.
const PREFIX: &str = "perry.setting.";

pub struct LocalStorageSettings;

/// The storage, or `None` if the browser does not give it. Reading the property can throw.
fn storage() -> Option<web_sys::Storage> {
    web_sys::window()?.local_storage().ok().flatten()
}

impl LocalSettingsBackend for LocalStorageSettings {
    fn get(&self, key: &str) -> Option<String> {
        storage()?
            .get_item(&format!("{PREFIX}{key}"))
            .ok()
            .flatten()
    }

    fn set(&self, key: &str, value: Option<&str>) {
        let Some(storage) = storage() else {
            return;
        };
        let key = format!("{PREFIX}{key}");
        let result = match value {
            Some(v) => storage.set_item(&key, v),
            None => storage.remove_item(&key),
        };
        if result.is_err() {
            tracing::debug!("cannot write the local setting {key}");
        }
    }
}
