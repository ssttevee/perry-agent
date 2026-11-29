//! The desktop backend of the local settings: a table in the SQLite client cache.

use perry_client_core::SqliteCache;
use perry_ui::model::local_settings::LocalSettingsBackend;
use std::sync::Arc;

pub struct CacheSettings(pub Arc<SqliteCache>);

impl LocalSettingsBackend for CacheSettings {
    fn get(&self, key: &str) -> Option<String> {
        self.0.get_local_setting(key).unwrap_or_else(|e| {
            tracing::warn!("cannot read the local setting {key}: {e}");
            None
        })
    }

    fn set(&self, key: &str, value: Option<&str>) {
        let result = match value {
            Some(v) => self.0.set_local_setting(key, v),
            None => self.0.remove_local_setting(key),
        };
        if let Err(e) = result {
            tracing::warn!("cannot write the local setting {key}: {e}");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use perry_ui::model::local_settings::{LocalSettings, SettingKey};
    use std::rc::Rc;

    struct Width;
    impl SettingKey for Width {
        type Value = u32;
        const KEY: &'static str = "test.width";
        fn default_value() -> u32 {
            540
        }
    }

    #[test]
    fn settings_survive_a_restart_in_a_temp_dir() {
        let dir =
            std::env::temp_dir().join(format!("perry-desktop-settings-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("client.db");
        {
            let cache = Arc::new(SqliteCache::open(&path).unwrap());
            let s = LocalSettings::new(Rc::new(CacheSettings(cache)));
            assert_eq!(s.get::<Width>(), 540);
            s.set::<Width>(&400);
            s.set::<Width>(&420);
        }
        let cache = Arc::new(SqliteCache::open(&path).unwrap());
        let s = LocalSettings::new(Rc::new(CacheSettings(cache)));
        assert_eq!(s.get::<Width>(), 420);
        s.reset::<Width>();
        assert_eq!(s.get::<Width>(), 540);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
