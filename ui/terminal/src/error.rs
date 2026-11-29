//! The error type of the crate.

/// An error from the terminal model.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    /// libghostty-vt returned an error.
    #[error("libghostty-vt: {0}")]
    Vt(#[from] libghostty_vt::Error),
    /// The platform has no secure random source.
    #[error("no secure random source: {0}")]
    Random(String),
}

/// A result with the crate error.
pub type Result<T> = std::result::Result<T, Error>;
