//! Error type of the `db` module.

/// Error from the storage layer.
#[derive(Debug, thiserror::Error)]
pub enum DbError {
    /// The SQL driver returned an error.
    #[error("database error: {0}")]
    Sql(#[source] sqlx::Error),
    /// A migration failed.
    #[error("migration error: {0}")]
    Migration(#[from] sqlx::migrate::MigrateError),
    /// The row does not exist.
    #[error("not found")]
    NotFound,
    /// A conditional write found another revision (HTTP 412).
    #[error("the revision does not match")]
    RevisionMismatch,
    /// A unique, foreign key or business rule blocked the change.
    #[error("conflict: {0}")]
    Conflict(String),
    /// The input is not valid, for example a wrong key length.
    #[error("invalid data: {0}")]
    InvalidData(String),
    /// Encryption or decryption failed. The message never holds secret data.
    #[error("crypto error: {0}")]
    Crypto(&'static str),
}

impl From<sqlx::Error> for DbError {
    fn from(err: sqlx::Error) -> Self {
        if let sqlx::Error::Database(db_err) = &err {
            // SQLite result code 19 (SQLITE_CONSTRAINT) has many extended codes, for example
            // 787 (foreign key) and 1811 (foreign key raised inside a trigger).
            // The low byte of an extended code is the primary code.
            let is_constraint = db_err
                .code()
                .and_then(|code| code.parse::<i32>().ok())
                .is_some_and(|code| code & 0xff == 19);
            if is_constraint {
                return DbError::Conflict(db_err.message().to_string());
            }
        }
        DbError::Sql(err)
    }
}

/// Result type of the `db` module.
pub type Result<T> = std::result::Result<T, DbError>;
