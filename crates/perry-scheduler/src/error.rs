//! Error type for schedule validation.

/// An error from schedule validation or time calculation.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum Error {
    /// The cron expression is not valid.
    #[error("invalid cron expression `{expr}`: {reason}")]
    InvalidCron {
        /// The expression that failed.
        expr: String,
        /// The reason from the cron parser.
        reason: String,
    },
    /// The time zone is not a known IANA name.
    #[error("unknown time zone `{0}`")]
    InvalidTimeZone(String),
}
