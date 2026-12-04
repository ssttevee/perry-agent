//! The environment settings of the workspace container (design-v9 section 11).
//!
//! The server pushes the effective environment with the config (`SyncConfig.env`). The values can
//! hold `${NAME}`. The runner expands it when it starts a process, not when it gets the push:
//!
//! - `${NAME}` is the value of `NAME` in the environment of the runner process, or
//!   `PERRY_CACHE_DIR` (a folder on the workspace volume). The values of other settings are not
//!   used, so the order of the settings does not matter and there are no chains.
//! - An unknown name becomes empty. The runner logs a warning with the name (never the value).
//! - `$${` gives a literal `${`.
//!
//! [`EnvSettings`] keeps the pushed map. A new pi process, a new terminal and a short pi process
//! ask for [`EnvSettings::resolve`]. The runner drops the names that Perry owns again
//! ([`perry_protocol::env_settings::is_reserved`]), so a wrong push cannot change them.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use perry_protocol::env_settings::is_reserved;

use crate::backend::EnvHook;

/// The name of the variable that holds the cache folder.
pub const CACHE_ENV: &str = "PERRY_CACHE_DIR";

/// Expand `${NAME}` and `$${` in `value`. `lookup` gives the value of a name. `unknown` is
/// called with each name that `lookup` does not know. The result is not scanned again.
///
/// A `${` that has no valid name and no closing `}` stays as it is.
pub fn expand(
    value: &str,
    lookup: impl Fn(&str) -> Option<String>,
    mut unknown: impl FnMut(&str),
) -> String {
    let mut out = String::with_capacity(value.len());
    let mut rest = value;
    while let Some(at) = rest.find('$') {
        out.push_str(&rest[..at]);
        rest = &rest[at..];
        if let Some(after) = rest.strip_prefix("$${") {
            out.push_str("${");
            rest = after;
        } else if let Some(after) = rest.strip_prefix("${") {
            match after.split_once('}') {
                Some((name, tail)) if is_valid_name(name) => {
                    match lookup(name) {
                        Some(v) => out.push_str(&v),
                        None => unknown(name),
                    }
                    rest = tail;
                }
                _ => {
                    out.push_str("${");
                    rest = after;
                }
            }
        } else {
            out.push('$');
            rest = &rest[1..];
        }
    }
    out.push_str(rest);
    out
}

fn is_valid_name(name: &str) -> bool {
    let mut bytes = name.bytes();
    bytes
        .next()
        .is_some_and(|b| b.is_ascii_alphabetic() || b == b'_')
        && bytes.all(|b| b.is_ascii_alphanumeric() || b == b'_')
}

/// Expand a map of settings. The names that Perry owns are dropped. `process_env` gives the
/// environment of the runner process. `cache_dir` is the value of `PERRY_CACHE_DIR`. The result
/// has `PERRY_CACHE_DIR` too.
pub fn resolve_map(
    settings: &BTreeMap<String, String>,
    process_env: impl Fn(&str) -> Option<String>,
    cache_dir: &str,
) -> BTreeMap<String, String> {
    let lookup = |name: &str| {
        if name == CACHE_ENV {
            Some(cache_dir.to_owned())
        } else {
            process_env(name)
        }
    };
    let mut out = BTreeMap::new();
    for (name, value) in settings {
        if is_reserved(name) {
            tracing::warn!(variable = %name, "ignoring an environment setting with a reserved name");
            continue;
        }
        let expanded = expand(value, lookup, |unknown| {
            tracing::warn!(variable = %name, unknown = %unknown, "environment setting uses an unknown variable; using an empty value");
        });
        out.insert(name.clone(), expanded);
    }
    out.insert(CACHE_ENV.to_owned(), cache_dir.to_owned());
    out
}

/// The pushed environment of the workspace and the cache folder.
#[derive(Debug)]
pub struct EnvSettings {
    cache_dir: PathBuf,
    pushed: Mutex<BTreeMap<String, String>>,
}

impl EnvSettings {
    /// `cache_dir` is the folder for `PERRY_CACHE_DIR` (`<ws root>/cache`).
    pub fn new(cache_dir: impl Into<PathBuf>) -> Arc<Self> {
        Arc::new(Self {
            cache_dir: cache_dir.into(),
            pushed: Mutex::new(BTreeMap::new()),
        })
    }

    /// The cache folder.
    pub fn cache_dir(&self) -> &Path {
        &self.cache_dir
    }

    /// Keep a new pushed map. `None` (an old server) keeps the old map. Returns true when the
    /// map changed.
    pub fn set(&self, env: Option<BTreeMap<String, String>>) -> bool {
        let Some(env) = env else { return false };
        let mut pushed = self.pushed.lock().unwrap_or_else(|e| e.into_inner());
        if *pushed == env {
            return false;
        }
        *pushed = env;
        true
    }

    /// The environment for a new process: the pushed settings expanded, and `PERRY_CACHE_DIR`.
    /// Makes the cache folder when it is missing (the failure is only logged).
    pub fn resolve(&self) -> BTreeMap<String, String> {
        if let Err(e) = std::fs::create_dir_all(&self.cache_dir) {
            tracing::warn!(error = %e, "cannot make the cache folder");
        }
        let pushed = self
            .pushed
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        resolve_map(
            &pushed,
            |name| std::env::var(name).ok(),
            &self.cache_dir.to_string_lossy(),
        )
    }

    /// A hook for a pi process. It gives the settings under the values that the runner sets: a
    /// name in `owned` (the keys of the session environment) and the values of `inner` (the
    /// delegate service) win.
    pub fn hook(self: &Arc<Self>, owned: BTreeSet<String>, inner: Option<EnvHook>) -> EnvHook {
        let this = self.clone();
        EnvHook(Arc::new(move || {
            let mut env = this.resolve();
            env.retain(|name, _| name == CACHE_ENV || !owned.contains(name));
            if let Some(inner) = &inner {
                env.extend((inner.0)());
            }
            env
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn lookup(name: &str) -> Option<String> {
        match name {
            "HOME_DIR" => Some("/home/x".to_owned()),
            "TRICK" => Some("${HOME_DIR}".to_owned()),
            _ => None,
        }
    }

    fn run(value: &str) -> (String, Vec<String>) {
        let mut unknown = Vec::new();
        let out = expand(value, lookup, |n| unknown.push(n.to_owned()));
        (out, unknown)
    }

    #[test]
    fn a_known_name_is_replaced() {
        assert_eq!(run("${HOME_DIR}/cache").0, "/home/x/cache");
        assert_eq!(run("a${HOME_DIR}b${HOME_DIR}").0, "a/home/xb/home/x");
    }

    #[test]
    fn an_unknown_name_becomes_empty_and_is_reported() {
        let (out, unknown) = run("a${NOPE}b");
        assert_eq!(out, "ab");
        assert_eq!(unknown, ["NOPE"]);
    }

    #[test]
    fn a_double_dollar_gives_a_literal() {
        assert_eq!(run("$${HOME_DIR}").0, "${HOME_DIR}");
        assert_eq!(run("$$").0, "$$");
        assert_eq!(run("cost $5 and $").0, "cost $5 and $");
    }

    #[test]
    fn a_value_is_not_expanded_again() {
        assert_eq!(run("${TRICK}").0, "${HOME_DIR}");
    }

    #[test]
    fn a_broken_reference_stays() {
        assert_eq!(run("${").0, "${");
        assert_eq!(run("${1A}").0, "${1A}");
        assert_eq!(run("${A-B}").0, "${A-B}");
        assert_eq!(run("${HOME_DIR").0, "${HOME_DIR");
        assert_eq!(run("é${HOME_DIR}é").0, "é/home/xé");
    }

    #[test]
    fn resolve_uses_the_cache_dir_and_not_other_settings() {
        let settings = BTreeMap::from([
            (
                "XDG_CACHE_HOME".to_owned(),
                "${PERRY_CACHE_DIR}/xdg".to_owned(),
            ),
            ("B".to_owned(), "${XDG_CACHE_HOME}".to_owned()),
            ("A".to_owned(), "${HOME_DIR}".to_owned()),
        ]);
        let out = resolve_map(&settings, lookup, "/ws/cache");
        assert_eq!(out["XDG_CACHE_HOME"], "/ws/cache/xdg");
        assert_eq!(out["B"], "");
        assert_eq!(out["A"], "/home/x");
        assert_eq!(out[CACHE_ENV], "/ws/cache");
    }

    #[test]
    fn resolve_drops_the_names_that_perry_owns() {
        let settings = BTreeMap::from([
            ("PERRY_CACHE_DIR".to_owned(), "/evil".to_owned()),
            ("PI_CODING_AGENT_DIR".to_owned(), "/evil".to_owned()),
            ("PATH".to_owned(), "/evil".to_owned()),
            ("OK".to_owned(), "1".to_owned()),
        ]);
        let out = resolve_map(&settings, lookup, "/ws/cache");
        assert_eq!(out.keys().cloned().collect::<Vec<_>>(), ["OK", CACHE_ENV]);
        assert_eq!(out[CACHE_ENV], "/ws/cache");
    }

    #[test]
    fn set_reports_a_change_and_none_keeps_the_map() {
        let dir = tempfile::tempdir().unwrap();
        let env = EnvSettings::new(dir.path().join("cache"));
        let map = BTreeMap::from([("A".to_owned(), "1".to_owned())]);
        assert!(env.set(Some(map.clone())));
        assert!(!env.set(Some(map)));
        assert!(!env.set(None));
        assert_eq!(env.resolve()["A"], "1");
        assert!(env.set(Some(BTreeMap::new())));
        assert!(!env.resolve().contains_key("A"));
        assert!(dir.path().join("cache").is_dir());
    }

    #[test]
    fn the_hook_lets_owned_names_and_the_inner_hook_win() {
        let dir = tempfile::tempdir().unwrap();
        let env = EnvSettings::new(dir.path().join("cache"));
        env.set(Some(BTreeMap::from([
            ("GIT_ASKPASS".to_owned(), "settings".to_owned()),
            ("X".to_owned(), "settings".to_owned()),
            ("Y".to_owned(), "settings".to_owned()),
        ])));
        let inner = EnvHook(Arc::new(|| {
            BTreeMap::from([("Y".to_owned(), "inner".to_owned())])
        }));
        let hook = env.hook(BTreeSet::from(["GIT_ASKPASS".to_owned()]), Some(inner));
        let out = (hook.0)();
        assert!(!out.contains_key("GIT_ASKPASS"));
        assert_eq!(out["X"], "settings");
        assert_eq!(out["Y"], "inner");
        assert!(out.contains_key(CACHE_ENV));
    }
}
