//! Rules for layer file paths, secret names and secret values.
//!
//! The runner checks the same rules again. It is a separate trust boundary.

/// Longest layer file path in bytes.
pub const MAX_PATH: usize = 512;
/// Largest layer file in bytes.
pub const MAX_FILE: usize = 1024 * 1024;
/// Most files in one layer.
pub const MAX_FILES: usize = 500;
/// Largest secret value in bytes.
pub const MAX_SECRET: usize = 64 * 1024;

/// Secret names with this prefix are for Perry. The API hides them and rejects writes.
pub const RESERVED_PREFIX: &str = "perry.";
const PROVIDER_PREFIX: &str = "provider.";
const GIT_PREFIX: &str = "git.";

/// What a secret is for. The name decides it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SecretKind {
    /// `provider.<name>`: the API key of a pi provider. It goes to `auth.json`.
    Provider(String),
    /// `git.<host>`: credentials for git over HTTPS. The value is `user:password`,
    /// or only a token (the user is then `x-access-token`).
    Git(String),
    /// `perry.*`: used by Perry itself.
    Reserved,
    /// Any other name.
    Unknown,
}

/// Get the kind of a secret name.
pub fn classify(name: &str) -> SecretKind {
    if name.starts_with(RESERVED_PREFIX) {
        SecretKind::Reserved
    } else if let Some(p) = name.strip_prefix(PROVIDER_PREFIX) {
        SecretKind::Provider(p.to_owned())
    } else if let Some(h) = name.strip_prefix(GIT_PREFIX) {
        SecretKind::Git(h.to_owned())
    } else {
        SecretKind::Unknown
    }
}

/// True for a secret that the API must not show.
pub fn is_hidden(name: &str) -> bool {
    // `ssh.<name>` is the private key of an SSH key. Only the SSH key routes write it
    // (WI-164), so the secret routes hide it and refuse writes.
    matches!(classify(name), SecretKind::Reserved) || name.starts_with("ssh.")
}

/// Check a layer file path.
///
/// The path must be relative, with `/` separators and no empty, `.` or `..` part.
/// `auth.json` is not a layer file name, because Perry generates it from the secrets.
pub fn check_layer_path(path: &str) -> Result<(), String> {
    if path.len() > MAX_PATH {
        return Err(format!("the path is longer than {MAX_PATH} bytes"));
    }
    perry_layers::LayerFiles::new()
        .insert(path, Vec::new())
        .map_err(|e| e.to_string())?;
    let last = path.rsplit('/').next().unwrap_or(path);
    if last == "auth.json" {
        return Err("auth.json is generated from the secrets and is not a layer file".to_owned());
    }
    if last.ends_with(".perry-tmp") {
        return Err("a file name must not end with .perry-tmp".to_owned());
    }
    Ok(())
}

/// Check the content of a layer file.
pub fn check_layer_content(content: &str) -> Result<(), String> {
    if content.len() > MAX_FILE {
        return Err(format!("the file is larger than {MAX_FILE} bytes"));
    }
    Ok(())
}

fn name_chars_ok(text: &str) -> bool {
    text.bytes()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
}

/// Check the name of a secret that a user writes.
pub fn check_secret_name(name: &str) -> Result<SecretKind, String> {
    if name.is_empty() || name.len() > 128 || !name_chars_ok(name) {
        return Err(
            "a secret name has 1 to 128 characters of a-z, A-Z, 0-9, dot, underscore and hyphen"
                .to_owned(),
        );
    }
    let kind = classify(name);
    match &kind {
        SecretKind::Reserved => Err(format!(
            "names that start with {RESERVED_PREFIX} are reserved"
        )),
        SecretKind::Unknown => Err(
            "a secret name must start with provider. (an API key) or git. (a git credential)"
                .to_owned(),
        ),
        SecretKind::Provider(p) if p.is_empty() => Err("the provider name is empty".to_owned()),
        SecretKind::Git(h) if h.is_empty() => Err("the git host is empty".to_owned()),
        SecretKind::Git(h)
            if h.len() > 255
                || !h.bytes().all(|b| {
                    b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'.' | b'-')
                }) =>
        {
            // The runner uses the same rule.
            Err("a git host has lower case letters, digits, dot and hyphen only".to_owned())
        }
        _ => Ok(kind),
    }
}

/// Split the value of a git secret into the user name and the password.
pub fn split_git_value(value: &str) -> (&str, &str) {
    match value.split_once(':') {
        Some((user, password)) => (user, password),
        None => ("x-access-token", value),
    }
}

/// Check the value of a secret.
pub fn check_secret_value(kind: &SecretKind, value: &str) -> Result<(), String> {
    if value.is_empty() {
        return Err("the value must not be empty".to_owned());
    }
    if value.len() > MAX_SECRET {
        return Err(format!("the value is larger than {MAX_SECRET} bytes"));
    }
    if value.chars().any(char::is_control) {
        return Err("the value must not have control characters or line breaks".to_owned());
    }
    if matches!(kind, SecretKind::Git(_)) {
        let (user, password) = split_git_value(value);
        if user.is_empty() || password.is_empty() {
            return Err("a git value is `user:password` or a token".to_owned());
        }
    }
    Ok(())
}
