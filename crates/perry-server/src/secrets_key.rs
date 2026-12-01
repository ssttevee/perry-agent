//! The secrets key: where it comes from and when the server makes a new one.
//!
//! - A configured key file must exist. A missing file is an error.
//! - Without a configured file, the server uses `<data_dir>/secrets.key`. When that file does
//!   not exist, the server makes a new random key there (mode 0600), but only when the
//!   database holds no encrypted secret. A new key could not decrypt old secrets.

use std::io::Write;
use std::path::{Path, PathBuf};

use rand::RngCore;
use sqlx::sqlite::SqliteConnectOptions;

use crate::db::SecretsKey;

/// The name of the automatic key file in the data directory.
pub const AUTO_KEY_FILE: &str = "secrets.key";

/// An error while the server reads or makes the secrets key.
#[derive(Debug, thiserror::Error)]
pub enum KeyError {
    #[error("cannot read the secrets key file {0}: {1}")]
    Read(PathBuf, String),
    #[error("the secrets key file must have 64 hex characters or 32 raw bytes")]
    Format,
    #[error("the configured secrets key file {0} does not exist")]
    ConfiguredMissing(PathBuf),
    #[error(
        "the secrets key {0} is missing, but the database already has encrypted secrets. \
         Restore the original key file there, or set PERRY_SECRETS_KEY_FILE. \
         Perry does not make a new key, because it could not decrypt the old secrets"
    )]
    MissingWithSecrets(PathBuf),
    #[error("cannot check the database for secrets, so Perry does not make a new key: {0}")]
    DatabaseCheck(String),
    #[error("cannot make the secrets key {0}: {1}")]
    Create(PathBuf, String),
}

/// Read a key file: 64 hex characters, or exactly 32 raw bytes.
pub fn read_key(path: &Path) -> Result<SecretsKey, KeyError> {
    let bytes =
        std::fs::read(path).map_err(|e| KeyError::Read(path.to_owned(), e.kind().to_string()))?;
    if let Ok(text) = std::str::from_utf8(&bytes)
        && let Ok(key) = SecretsKey::from_hex(text.trim())
    {
        return Ok(key);
    }
    SecretsKey::from_slice(&bytes).map_err(|_| KeyError::Format)
}

/// True when the database file has at least one encrypted secret. A missing file, or a file
/// without the `secrets` table, has none. Any other problem is an error.
async fn database_has_secrets(db_path: &Path) -> Result<bool, KeyError> {
    use sqlx::Connection;
    if !db_path.exists() {
        return Ok(false);
    }
    let check = |e: sqlx::Error| KeyError::DatabaseCheck(e.to_string());
    let options = SqliteConnectOptions::new()
        .filename(db_path)
        .read_only(true)
        .create_if_missing(false)
        .busy_timeout(std::time::Duration::from_secs(5));
    let mut conn = sqlx::SqliteConnection::connect_with(&options)
        .await
        .map_err(check)?;
    let table: Option<(String,)> =
        sqlx::query_as("SELECT name FROM sqlite_master WHERE type = 'table' AND name = 'secrets'")
            .fetch_optional(&mut conn)
            .await
            .map_err(check)?;
    if table.is_none() {
        return Ok(false);
    }
    let row: Option<(i64,)> = sqlx::query_as("SELECT 1 FROM secrets LIMIT 1")
        .fetch_optional(&mut conn)
        .await
        .map_err(check)?;
    Ok(row.is_some())
}

/// Make the key file. `Ok(false)` means that another process made it first.
///
/// The key goes to a temporary file first. A hard link then gives it the final name. The link
/// fails when the name exists, so it never overwrites a key. A reader never sees an empty or
/// a partial key file.
fn create_key_file(path: &Path) -> std::io::Result<bool> {
    let mut key = [0u8; 32];
    rand::rngs::OsRng.fill_bytes(&mut key);
    let hex: String = key.iter().map(|b| format!("{b:02x}")).collect();
    let mut tmp_name = path.as_os_str().to_owned();
    tmp_name.push(format!(".tmp{}", std::process::id()));
    let tmp = PathBuf::from(tmp_name);
    let _ = std::fs::remove_file(&tmp);
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let result = (|| {
        let mut file = options.open(&tmp)?;
        file.write_all(hex.as_bytes())?;
        file.write_all(b"\n")?;
        file.sync_all()?;
        drop(file);
        match std::fs::hard_link(&tmp, path) {
            Ok(()) => Ok(true),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => Ok(false),
            Err(e) => Err(e),
        }
    })();
    let _ = std::fs::remove_file(&tmp);
    result
}

/// Find the key of the server.
///
/// `configured` is `secrets_key_file` of the config. `data_dir` must exist.
pub async fn load_or_create(
    configured: Option<&Path>,
    data_dir: &Path,
) -> Result<SecretsKey, KeyError> {
    if let Some(path) = configured {
        if !path.exists() {
            return Err(KeyError::ConfiguredMissing(path.to_owned()));
        }
        return read_key(path);
    }
    let path = data_dir.join(AUTO_KEY_FILE);
    if path.exists() {
        return read_key(&path);
    }
    if database_has_secrets(&data_dir.join("perry.db")).await? {
        return Err(KeyError::MissingWithSecrets(path));
    }
    match create_key_file(&path) {
        Ok(true) => {
            tracing::warn!(
                path = %path.display(),
                "made a new secrets key. Back it up apart from the database: without it the stored secrets cannot be read"
            );
        }
        Ok(false) => tracing::info!("another process made the secrets key first"),
        Err(e) => return Err(KeyError::Create(path, e.kind().to_string())),
    }
    read_key(&path)
}

#[cfg(test)]
mod tests {
    use super::*;

    async fn db_with_secret(dir: &Path, with_secret: bool) {
        use sqlx::Connection;
        let options = SqliteConnectOptions::new()
            .filename(dir.join("perry.db"))
            .create_if_missing(true);
        let mut conn = sqlx::SqliteConnection::connect_with(&options)
            .await
            .unwrap();
        sqlx::query("CREATE TABLE secrets (id TEXT, value_encrypted BLOB NOT NULL)")
            .execute(&mut conn)
            .await
            .unwrap();
        if with_secret {
            sqlx::query("INSERT INTO secrets VALUES ('a', x'00')")
                .execute(&mut conn)
                .await
                .unwrap();
        }
    }

    #[tokio::test]
    async fn a_fresh_data_directory_gets_a_key_that_is_kept() {
        let dir = tempfile::tempdir().unwrap();
        let first = load_or_create(None, dir.path()).await.unwrap();
        let path = dir.path().join(AUTO_KEY_FILE);
        assert!(path.is_file());
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&path).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o600);
        }
        // The second start reads the same key and does not make another one.
        let again = std::fs::read_to_string(&path).unwrap();
        let second = load_or_create(None, dir.path()).await.unwrap();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), again);
        let _ = (first, second);
    }

    #[tokio::test]
    async fn a_configured_missing_key_is_an_error() {
        let dir = tempfile::tempdir().unwrap();
        let missing = dir.path().join("nope.key");
        let err = load_or_create(Some(&missing), dir.path())
            .await
            .unwrap_err();
        assert!(matches!(err, KeyError::ConfiguredMissing(_)), "{err}");
        // It did not make a key in the data directory either.
        assert!(!dir.path().join(AUTO_KEY_FILE).exists());
    }

    #[tokio::test]
    async fn no_new_key_when_the_database_has_secrets() {
        let dir = tempfile::tempdir().unwrap();
        db_with_secret(dir.path(), true).await;
        let err = load_or_create(None, dir.path()).await.unwrap_err();
        assert!(matches!(err, KeyError::MissingWithSecrets(_)), "{err}");
        assert!(!dir.path().join(AUTO_KEY_FILE).exists());
    }

    #[tokio::test]
    async fn a_database_without_secrets_allows_a_new_key() {
        let dir = tempfile::tempdir().unwrap();
        db_with_secret(dir.path(), false).await;
        load_or_create(None, dir.path()).await.unwrap();
        assert!(dir.path().join(AUTO_KEY_FILE).is_file());
    }

    #[tokio::test]
    async fn an_unreadable_database_is_an_error() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("perry.db"),
            b"this is not a database at all",
        )
        .unwrap();
        let err = load_or_create(None, dir.path()).await.unwrap_err();
        assert!(matches!(err, KeyError::DatabaseCheck(_)), "{err}");
        assert!(!dir.path().join(AUTO_KEY_FILE).exists());
    }

    #[test]
    fn a_second_create_does_not_overwrite() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("k");
        assert!(create_key_file(&path).unwrap());
        let before = std::fs::read(&path).unwrap();
        assert!(!create_key_file(&path).unwrap());
        assert_eq!(std::fs::read(&path).unwrap(), before);
    }

    #[test]
    fn a_key_file_has_hex_or_raw_bytes() {
        let dir = tempfile::tempdir().unwrap();
        let hex = dir.path().join("hex");
        std::fs::write(&hex, format!("{}\n", "ab".repeat(32))).unwrap();
        assert!(read_key(&hex).is_ok());
        let raw = dir.path().join("raw");
        std::fs::write(&raw, [7u8; 32]).unwrap();
        assert!(read_key(&raw).is_ok());
        let bad = dir.path().join("bad");
        std::fs::write(&bad, b"short").unwrap();
        assert!(matches!(read_key(&bad), Err(KeyError::Format)));
    }
}
