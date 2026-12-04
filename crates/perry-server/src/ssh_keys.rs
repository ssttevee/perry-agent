//! SSH keys: key material, the key sets of the runners and the push (WI-164, design-v11
//! section 3).
//!
//! - [`generate`] and [`import`] make the data of a new key. The private key is in OpenSSH
//!   format. A key with a passphrase stays encrypted. Perry never sees the passphrase of an
//!   imported key, and it does not store the passphrase of a generated key.
//! - [`workspace_key_set`] and [`user_key_set`] read the keys and decrypt the private keys,
//!   only for the push to a runner.
//! - [`prepare_session`] and [`revoke_session`] give the user keys to the runner for a private
//!   session, and take them back.
//!
//! No function here logs a key or a passphrase. The names and the fingerprints are not secret.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

use perry_protocol::runner::{ApiKey, RunnerSshKey};
use perry_protocol::{SecretScope as ProtoScope, SessionId, WorkspaceId};
use ssh_key::{Algorithm, HashAlg, LineEnding, PrivateKey};

use crate::api::{RunnerClient, RunnerError};
use crate::db::{Db, DbError, SecretScope, SshKeyRow};

/// The most keys at one level.
pub const MAX_KEYS_PER_LEVEL: i64 = 32;
/// The largest private key text in bytes.
pub const MAX_PRIVATE_KEY: usize = 32 * 1024;
/// The default time that an unlocked key stays in an agent, in seconds (1 hour).
pub const DEFAULT_UNLOCK_TTL_SECS: u64 = 3600;

static UNLOCK_TTL_SECS: AtomicU64 = AtomicU64::new(DEFAULT_UNLOCK_TTL_SECS);

/// Set the unlock time (the setting `api.ssh_unlock_ttl_secs`). The app calls it when it builds
/// the state. A value of 0 means the default.
pub fn set_unlock_ttl(secs: u64) {
    let secs = if secs == 0 {
        DEFAULT_UNLOCK_TTL_SECS
    } else {
        secs
    };
    UNLOCK_TTL_SECS.store(secs, Ordering::Relaxed);
}

/// The time that an unlocked key stays in an agent, in seconds.
pub fn unlock_ttl_secs() -> u64 {
    UNLOCK_TTL_SECS.load(Ordering::Relaxed)
}

/// The data of a new key, as the database stores it.
pub struct KeyMaterial {
    /// The private key in OpenSSH format. Encrypted when `has_passphrase`.
    pub private_key: String,
    pub key_type: String,
    /// The public key as one line, without a comment.
    pub public_key: String,
    pub fingerprint: String,
    pub has_passphrase: bool,
}

impl std::fmt::Debug for KeyMaterial {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("KeyMaterial")
            .field("key_type", &self.key_type)
            .field("fingerprint", &self.fingerprint)
            .field("has_passphrase", &self.has_passphrase)
            .finish_non_exhaustive()
    }
}

/// Check the name of a key: 1 to 64 characters of `a-z`, `A-Z`, `0-9`, dot, underscore and
/// hyphen, and the first character is a letter or a digit.
pub fn check_name(name: &str) -> Result<(), String> {
    let first_ok = name
        .bytes()
        .next()
        .is_some_and(|b| b.is_ascii_alphanumeric());
    let rest_ok = name
        .bytes()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'));
    if name.len() > 64 || !first_ok || !rest_ok {
        return Err(
            "a key name has 1 to 64 characters of a-z, A-Z, 0-9, dot, underscore and hyphen, \
             and starts with a letter or a digit"
                .to_owned(),
        );
    }
    Ok(())
}

fn describe(key: &PrivateKey) -> Result<(String, String, String), String> {
    let mut public = key.public_key().clone();
    // The comment of an imported key can name a person or a computer. Perry does not show it.
    public.set_comment("");
    let line = public
        .to_openssh()
        .map_err(|_| "the public key cannot be written".to_owned())?;
    Ok((
        key.algorithm().as_str().to_owned(),
        line.trim().to_owned(),
        key.fingerprint(HashAlg::Sha256).to_string(),
    ))
}

/// Make a new `ed25519` key. With a passphrase the private key is encrypted with it.
pub fn generate(name: &str, passphrase: Option<&str>) -> Result<KeyMaterial, String> {
    let mut rng = rand::rngs::OsRng;
    let mut key = PrivateKey::random(&mut rng, Algorithm::Ed25519)
        .map_err(|_| "the key cannot be generated".to_owned())?;
    key.set_comment(format!("perry-{name}"));
    let has_passphrase = passphrase.is_some_and(|p| !p.is_empty());
    if let Some(passphrase) = passphrase.filter(|p| !p.is_empty()) {
        key = key
            .encrypt(&mut rng, passphrase)
            .map_err(|_| "the key cannot be encrypted".to_owned())?;
    }
    material(&key, has_passphrase)
}

fn material(key: &PrivateKey, has_passphrase: bool) -> Result<KeyMaterial, String> {
    let (key_type, public_key, fingerprint) = describe(key)?;
    let private_key = key
        .to_openssh(LineEnding::LF)
        .map_err(|_| "the key cannot be written".to_owned())?
        .to_string();
    Ok(KeyMaterial {
        private_key,
        key_type,
        public_key,
        fingerprint,
        has_passphrase,
    })
}

/// Read a private key that a user pasted. The server reads the public part without the
/// passphrase (OpenSSH keys keep it in plain form). A key in another format gets a clear
/// refusal. The text is not part of any error.
pub fn import(text: &str) -> Result<KeyMaterial, String> {
    if text.len() > MAX_PRIVATE_KEY {
        return Err(format!(
            "the private key is larger than {MAX_PRIVATE_KEY} bytes"
        ));
    }
    let text = text.replace("\r\n", "\n");
    let text = text.trim();
    if text.is_empty() {
        return Err("the private key is empty".to_owned());
    }
    if !text.starts_with("-----BEGIN OPENSSH PRIVATE KEY-----") {
        let legacy = [
            "-----BEGIN RSA PRIVATE KEY-----",
            "-----BEGIN EC PRIVATE KEY-----",
            "-----BEGIN DSA PRIVATE KEY-----",
            "-----BEGIN PRIVATE KEY-----",
            "-----BEGIN ENCRYPTED PRIVATE KEY-----",
        ];
        if legacy.iter().any(|h| text.contains(h)) {
            return Err(
                "this key is in an old PEM format. Perry reads only the OpenSSH format \
                 (-----BEGIN OPENSSH PRIVATE KEY-----). Convert it with `ssh-keygen -p -f <file>`, \
                 which writes the OpenSSH format with OpenSSH 7.8 or newer"
                    .to_owned(),
            );
        }
        if text.starts_with("PuTTY-User-Key-File") {
            return Err(
                "this key is a PuTTY key. Export it as an OpenSSH key with PuTTYgen first"
                    .to_owned(),
            );
        }
        if text.starts_with("ssh-") || text.starts_with("ecdsa-") || text.starts_with("sk-") {
            return Err("this is a public key. Paste the private key".to_owned());
        }
        return Err("this is not a private key in the OpenSSH format \
             (-----BEGIN OPENSSH PRIVATE KEY-----)"
            .to_owned());
    }
    let key = PrivateKey::from_openssh(text).map_err(|_| {
        "the private key cannot be read. Check that the whole text is there, with the BEGIN and \
         END lines"
            .to_owned()
    })?;
    match key.algorithm() {
        Algorithm::Ed25519 | Algorithm::Rsa { .. } | Algorithm::Ecdsa { .. } => {}
        Algorithm::SkEd25519 | Algorithm::SkEcdsaSha2NistP256 => {
            return Err("keys on a security key (FIDO) are not supported yet".to_owned());
        }
        _ => return Err("this key type is not supported".to_owned()),
    }
    let has_passphrase = key.is_encrypted();
    material(&key, has_passphrase)
}

/// The view of a key row for the clients.
pub fn info(row: &SshKeyRow) -> perry_protocol::SshKeyInfo {
    perry_protocol::SshKeyInfo {
        scope: proto_scope(row.scope),
        name: row.name.clone(),
        key_type: row.key_type.clone(),
        public_key: row.public_key.clone(),
        fingerprint: row.fingerprint.clone(),
        has_passphrase: row.has_passphrase,
        created_at: row.created_at.clone(),
        updated_at: row.updated_at.clone(),
    }
}

fn proto_scope(scope: SecretScope) -> ProtoScope {
    match scope {
        SecretScope::Global => ProtoScope::Global,
        SecretScope::Workspace => ProtoScope::Workspace,
        SecretScope::User => ProtoScope::User,
    }
}

/// The wire form of a key row. The private key is decrypted here. Only the push to a runner
/// calls this. A key whose secret is missing or unreadable is skipped, and the log has the id
/// and the name only.
async fn runner_key(db: &Db, row: &SshKeyRow) -> Option<RunnerSshKey> {
    let bytes = match db.ssh_private_key(row).await {
        Ok(Some(bytes)) => bytes,
        Ok(None) => {
            tracing::warn!(key = %row.name, "an SSH key has no private key and is skipped");
            return None;
        }
        Err(_) => {
            tracing::warn!(key = %row.name, "an SSH key cannot be read and is skipped");
            return None;
        }
    };
    let private_key = String::from_utf8(bytes).ok()?;
    Some(RunnerSshKey {
        id: row.id.clone(),
        scope: proto_scope(row.scope),
        name: row.name.clone(),
        public_key: row.public_key.clone(),
        fingerprint: row.fingerprint.clone(),
        has_passphrase: row.has_passphrase,
        private_key: ApiKey(private_key),
    })
}

/// The instance keys and the workspace keys of a workspace, merged by name. A workspace key
/// replaces an instance key with the same name (design-v11 section 3.2).
pub async fn workspace_key_set(db: &Db, workspace_id: &str) -> Result<Vec<RunnerSshKey>, DbError> {
    let mut by_name: BTreeMap<String, SshKeyRow> = BTreeMap::new();
    for row in db.list_ssh_keys(SecretScope::Global, None).await? {
        by_name.insert(row.name.clone(), row);
    }
    for row in db
        .list_ssh_keys(SecretScope::Workspace, Some(workspace_id))
        .await?
    {
        by_name.insert(row.name.clone(), row);
    }
    let mut out = Vec::new();
    for row in by_name.values() {
        if let Some(key) = runner_key(db, row).await {
            out.push(key);
        }
    }
    Ok(out)
}

/// The user keys of one user.
pub async fn user_key_set(db: &Db, user_id: &str) -> Result<Vec<RunnerSshKey>, DbError> {
    let mut out = Vec::new();
    for row in db.list_ssh_keys(SecretScope::User, Some(user_id)).await? {
        if let Some(key) = runner_key(db, &row).await {
            out.push(key);
        }
    }
    Ok(out)
}

/// Push the keys of the workspace agent to a runner. A runner that does not know the message
/// (`unsupported`) is not an error. With no keys, a runner that is not connected is not an
/// error either.
pub async fn push_workspace_keys(
    db: &Db,
    runner: &dyn RunnerClient,
    workspace: WorkspaceId,
) -> Result<(), crate::layers::PushError> {
    let keys = workspace_key_set(db, &workspace.to_string()).await?;
    let empty = keys.is_empty();
    match runner.set_ssh_keys(workspace, keys).await {
        Ok(()) => Ok(()),
        Err(RunnerError::Rejected { code, .. }) if code == "unsupported" => {
            tracing::debug!(%workspace, "the runner does not know SSH keys");
            Ok(())
        }
        Err(RunnerError::Unavailable(_)) if empty => Ok(()),
        Err(err) => Err(err.into()),
    }
}

/// The owner of a private session: the user whose keys it may use. `None` for a shared
/// session. A child of a private session has the owner of its root, as in
/// [`crate::api::agent_actions::acting_user`].
pub async fn private_owner(
    st: &crate::api::AppState,
    session: &crate::db::Session,
) -> Result<Option<String>, DbError> {
    let mut root = session.clone();
    for _ in 0..8 {
        let Some(parent) = root.parent_session_id.clone() else {
            break;
        };
        match st.db.get_session(&parent).await? {
            Some(p) => root = p,
            None => break,
        }
    }
    if session.private || root.private {
        Ok(Some(root.created_by.clone()))
    } else {
        Ok(None)
    }
}

fn session_lock_for(session: SessionId) -> Arc<tokio::sync::Mutex<()>> {
    static LOCKS: OnceLock<Mutex<HashMap<SessionId, Arc<tokio::sync::Mutex<()>>>>> =
        OnceLock::new();
    LOCKS
        .get_or_init(Mutex::default)
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .entry(session)
        .or_default()
        .clone()
}

/// Lock the SSH keys of one session. A send of keys and the change from private to shared take
/// it, so a late send cannot give the keys back to a session that has just become shared.
pub async fn lock_session(session: SessionId) -> tokio::sync::OwnedMutexGuard<()> {
    session_lock_for(session).lock_owned().await
}

fn unsynced() -> &'static Mutex<HashSet<SessionId>> {
    static SET: OnceLock<Mutex<HashSet<SessionId>>> = OnceLock::new();
    SET.get_or_init(Mutex::default)
}

/// A session whose last send of keys failed. The runner can still hold an agent with keys that
/// the server has removed, so the change to shared must take the keys back (also with no user
/// key now). The state is in memory: a restart of the server forgets it.
pub fn is_unsynced(session: SessionId) -> bool {
    unsynced()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .contains(&session)
}

fn mark_synced(session: SessionId, ok: bool) {
    let mut set = unsynced().lock().unwrap_or_else(|e| e.into_inner());
    if ok {
        set.remove(&session);
    } else {
        set.insert(session);
    }
}

/// Send the keys of a session. The caller holds [`lock_session`].
async fn send_session_keys(
    st: &crate::api::AppState,
    workspace: WorkspaceId,
    session: SessionId,
    keys: Vec<RunnerSshKey>,
) -> Result<(), RunnerError> {
    let result = match st
        .runner
        .set_session_ssh_keys(workspace, session, keys)
        .await
    {
        // An old runner has no agents.
        Err(RunnerError::Rejected { code, .. }) if code == "unsupported" => Ok(()),
        other => other,
    };
    mark_synced(session, result.is_ok());
    result
}

/// Give a runner the user keys of a private session, before a process or a terminal of the
/// session starts. A shared session gets nothing. A failure is logged and the start goes on:
/// the session then has the workspace keys only (a failure never gives more keys).
pub async fn prepare_session(
    st: &crate::api::AppState,
    workspace: WorkspaceId,
    session: SessionId,
) {
    let _guard = lock_session(session).await;
    let result: Result<(), String> = async {
        // The session is read inside the lock: a change to shared is complete or not started.
        let Some(row) = st
            .db
            .get_session(&session.to_string())
            .await
            .map_err(|e| e.to_string())?
        else {
            return Ok(());
        };
        let Some(owner) = private_owner(st, &row).await.map_err(|e| e.to_string())? else {
            return Ok(());
        };
        let keys = user_key_set(&st.db, &owner)
            .await
            .map_err(|e| e.to_string())?;
        if keys.is_empty() && !is_unsynced(session) {
            return Ok(());
        }
        send_session_keys(st, workspace, session, keys)
            .await
            .map_err(|e| e.to_string())
    }
    .await;
    if let Err(err) = result {
        tracing::warn!(%session, %err, "cannot give the SSH keys to the runner for a session");
    }
}

/// Take the user keys of a session from its runner and end the pending unlock dialogs of the
/// session. The caller holds [`lock_session`] and keeps it until the session is shared.
pub async fn revoke_session(
    st: &crate::api::AppState,
    workspace: WorkspaceId,
    session: SessionId,
) -> Result<(), RunnerError> {
    st.agent_confirms.cancel_session(session);
    send_session_keys(st, workspace, session, Vec::new()).await
}

/// Send the user keys of one user to the runners of the private sessions of that user that are
/// not archived. A change of a user key goes through here. An empty list (the last key was
/// deleted) removes the agent of the session.
pub async fn push_user_keys(st: &crate::api::AppState, user_id: &str) {
    let sessions = match st.db.private_sessions_of(user_id).await {
        Ok(rows) => rows,
        Err(err) => {
            tracing::warn!(%err, "cannot list the private sessions for an SSH key change");
            return;
        }
    };
    for (workspace_id, session_id) in sessions {
        let (Ok(workspace), Ok(session)) = (workspace_id.parse(), session_id.parse::<SessionId>())
        else {
            continue;
        };
        let _guard = lock_session(session).await;
        // Read inside the lock: a session that became shared gets nothing, and the keys are the
        // newest keys.
        let still_private = match st.db.get_session(&session_id).await {
            Ok(Some(row)) => matches!(private_owner(st, &row).await, Ok(Some(o)) if o == user_id),
            _ => false,
        };
        if !still_private {
            continue;
        }
        let keys = match user_key_set(&st.db, user_id).await {
            Ok(keys) => keys,
            Err(err) => {
                tracing::warn!(%err, "cannot read the user SSH keys");
                return;
            }
        };
        if let Err(err) = send_session_keys(st, workspace, session, keys).await {
            tracing::debug!(%session, %err, "the SSH keys of a session were not pushed");
        }
    }
}
