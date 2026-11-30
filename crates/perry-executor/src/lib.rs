//! The Perry executor: a machine that runs commands for Perry sessions.
//!
//! This crate is empty for now. WI-089 fills it. See `docs/design-v6.md`.

/// The version of this crate, as the bin prints it.
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

/// The text that `perry-executor --version` prints.
pub fn version_line() -> String {
    format!("perry-executor {VERSION}")
}

#[cfg(test)]
mod tests {
    #[test]
    fn version_line_has_name_and_version() {
        assert_eq!(
            super::version_line(),
            format!("perry-executor {}", env!("CARGO_PKG_VERSION"))
        );
    }
}
