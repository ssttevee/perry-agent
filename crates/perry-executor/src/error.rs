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
    /// An upgrade failed. The installed program did not change.
    #[error("upgrade: {0}")]
    Upgrade(String),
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

/// The hint for a server certificate that no trusted CA signed.
pub const UNKNOWN_ISSUER_HINT: &str =
    "the server uses a CA that this machine does not trust; pass --ca-cert <file>";

/// Show an error and all its causes, for example `a: b: c`. When a cause is an unknown
/// certificate issuer, add a hint about `--ca-cert`.
pub fn format_error_chain(error: &(dyn std::error::Error + 'static)) -> String {
    let mut text = error.to_string();
    let mut unknown_issuer = mentions_unknown_issuer(error);
    let mut source = error.source();
    while let Some(cause) = source {
        let part = cause.to_string();
        // Some errors repeat the text of their cause. Show it once.
        if !text.ends_with(&part) {
            text.push_str(": ");
            text.push_str(&part);
        }
        unknown_issuer |= mentions_unknown_issuer(cause);
        source = cause.source();
    }
    if unknown_issuer {
        text.push_str(" (");
        text.push_str(UNKNOWN_ISSUER_HINT);
        text.push(')');
    }
    text
}

fn mentions_unknown_issuer(error: &(dyn std::error::Error + 'static)) -> bool {
    if let Some(rustls::Error::InvalidCertificate(rustls::CertificateError::UnknownIssuer)) =
        error.downcast_ref::<rustls::Error>()
    {
        return true;
    }
    error.to_string().contains("UnknownIssuer")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Debug, thiserror::Error)]
    #[error("outer")]
    struct Outer(#[source] Inner);

    #[derive(Debug, thiserror::Error)]
    #[error("inner")]
    struct Inner;

    #[test]
    fn the_chain_shows_every_cause() {
        assert_eq!(format_error_chain(&Outer(Inner)), "outer: inner");
    }

    #[test]
    fn an_unknown_issuer_adds_the_hint() {
        let e = rustls::Error::InvalidCertificate(rustls::CertificateError::UnknownIssuer);
        let text = format_error_chain(&e);
        assert!(text.contains("UnknownIssuer"), "{text}");
        assert!(text.contains("--ca-cert <file>"), "{text}");
    }
}
