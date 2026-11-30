//! The local settings store: typed keys over a raw text backend. It does not use GPUI.
//!
//! Local settings belong to this device and this app, not to a server account. Examples are the
//! theme, the width of the right panel and the collapsed shelves of the sidebar.
//!
//! - A key is a type that implements [`SettingKey`]. It names the storage key, the value type
//!   and the default. An item that needs a setting defines its own key type next to its code.
//! - [`LocalSettings`] stores a value as JSON text in a [`LocalSettingsBackend`].
//! - A read never fails. A missing key, a backend error and a bad value all give the default.
//!   A failed write has no visible effect. Both log at the `debug` level.
//! - The backend is supplied by the platform through `Host::local_settings`. Desktop: a table
//!   in the SQLite client cache (`perry-desktop`). Web: `localStorage` (`perry-web`).
//!   [`MemorySettings`] serves tests and hosts that have no storage.
//!
//! Use `views::local_settings(cx)` to get the store in a view.

use serde::Serialize;
use serde::de::DeserializeOwned;
use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

/// Raw storage of text values. Implementations hide their errors: `get` gives `None` and `set`
/// does nothing when the storage fails.
pub trait LocalSettingsBackend {
    fn get(&self, key: &str) -> Option<String>;
    /// Store a value, or remove the key when `value` is `None`.
    fn set(&self, key: &str, value: Option<&str>);
}

/// A typed setting.
pub trait SettingKey {
    /// The type of the value. It is stored as JSON.
    type Value: Serialize + DeserializeOwned;
    /// The storage key. Use a dotted lower-case name, for example `panel.width`. It never
    /// changes after release, because it names stored data.
    const KEY: &'static str;
    /// The value when the key is not set or cannot be read.
    fn default_value() -> Self::Value;
}

/// The typed store. It is cheap to clone.
#[derive(Clone)]
pub struct LocalSettings {
    backend: Rc<dyn LocalSettingsBackend>,
}

impl std::fmt::Debug for LocalSettings {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("LocalSettings")
    }
}

impl LocalSettings {
    pub fn new(backend: Rc<dyn LocalSettingsBackend>) -> Self {
        Self { backend }
    }

    /// A store in memory. It is lost when the app ends.
    pub fn in_memory() -> Self {
        Self::new(Rc::new(MemorySettings::default()))
    }

    /// The stored value, or the default.
    pub fn get<K: SettingKey>(&self) -> K::Value {
        let Some(text) = self.backend.get(K::KEY) else {
            return K::default_value();
        };
        serde_json::from_str(&text).unwrap_or_else(|e| {
            tracing::debug!("bad local setting {}: {e}", K::KEY);
            K::default_value()
        })
    }

    /// Store a value.
    pub fn set<K: SettingKey>(&self, value: &K::Value) {
        match serde_json::to_string(value) {
            Ok(text) => self.backend.set(K::KEY, Some(&text)),
            Err(e) => tracing::debug!("cannot encode local setting {}: {e}", K::KEY),
        }
    }

    /// Remove the stored value. The next read gives the default.
    pub fn reset<K: SettingKey>(&self) {
        self.backend.set(K::KEY, None);
    }
}

/// A backend in memory.
#[derive(Default)]
pub struct MemorySettings {
    values: RefCell<HashMap<String, String>>,
}

impl LocalSettingsBackend for MemorySettings {
    fn get(&self, key: &str) -> Option<String> {
        self.values.borrow().get(key).cloned()
    }

    fn set(&self, key: &str, value: Option<&str>) {
        let mut values = self.values.borrow_mut();
        match value {
            Some(v) => values.insert(key.to_owned(), v.to_owned()),
            None => values.remove(key),
        };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Width;
    impl SettingKey for Width {
        type Value = u32;
        const KEY: &'static str = "test.width";
        fn default_value() -> u32 {
            540
        }
    }

    struct Names;
    impl SettingKey for Names {
        type Value = Vec<String>;
        const KEY: &'static str = "test.names";
        fn default_value() -> Vec<String> {
            vec!["x".into()]
        }
    }

    #[test]
    fn a_missing_key_gives_the_default() {
        let s = LocalSettings::in_memory();
        assert_eq!(s.get::<Width>(), 540);
        assert_eq!(s.get::<Names>(), vec!["x".to_owned()]);
    }

    #[test]
    fn a_value_round_trips_and_reset_restores_the_default() {
        let s = LocalSettings::in_memory();
        s.set::<Width>(&400);
        s.set::<Names>(&vec!["a".into(), "b".into()]);
        assert_eq!(s.get::<Width>(), 400);
        assert_eq!(s.get::<Names>(), vec!["a".to_owned(), "b".to_owned()]);
        s.reset::<Width>();
        assert_eq!(s.get::<Width>(), 540);
        assert_eq!(s.get::<Names>().len(), 2);
    }

    #[test]
    fn a_bad_stored_value_gives_the_default() {
        let backend = Rc::new(MemorySettings::default());
        let s = LocalSettings::new(backend.clone());
        backend.set("test.width", Some("not json"));
        assert_eq!(s.get::<Width>(), 540);
        backend.set("test.width", Some("\"a string\""));
        assert_eq!(s.get::<Width>(), 540);
    }

    /// A backend that fails every call, like a blocked `localStorage`.
    struct Broken;
    impl LocalSettingsBackend for Broken {
        fn get(&self, _: &str) -> Option<String> {
            None
        }
        fn set(&self, _: &str, _: Option<&str>) {}
    }

    #[test]
    fn a_broken_backend_gives_defaults_and_does_not_fail() {
        let s = LocalSettings::new(Rc::new(Broken));
        s.set::<Width>(&1);
        assert_eq!(s.get::<Width>(), 540);
        s.reset::<Width>();
    }
}
