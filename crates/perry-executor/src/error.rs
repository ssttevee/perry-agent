//! The error type of the library.

pub type Result<T, E = Error> = std::result::Result<T, E>;

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("config: {0}")]
    Config(String),
    #[error("io: {0}")]
    Io(#[from] std::io::Error),
    #[error("enroll: {0}")]
    Enroll(String),
    #[error("connection: {0}")]
    Connection(String),
    /// A git command failed.
    #[error("git: {0}")]
    Git(String),
    /// A forced file failed a rule. The exec ends with `invalid_forced_file`.
    #[error("invalid forced file: {0}")]
    InvalidForcedFile(String),
    /// A bundle or an exec request is not usable.
    #[error("{0}")]
    Bundle(String),
}
