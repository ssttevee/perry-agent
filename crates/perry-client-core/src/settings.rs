//! Types for the settings calls (WI-022): the sync state of a config write, the config layer
//! target and the encoding of file paths.

use perry_protocol::WorkspaceId;

/// The `x-perry-sync` header of a config or secret write (design section 10).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SyncState {
    /// The runner has the change.
    Ok,
    /// The push to the runner failed. The next runner connect pushes again.
    Pending,
    /// The response had no header, or an unknown value.
    Unknown,
}

impl SyncState {
    pub(crate) fn from_header(value: Option<&str>) -> Self {
        match value.map(str::trim) {
            Some("ok") => Self::Ok,
            Some("pending") => Self::Pending,
            _ => Self::Unknown,
        }
    }

    pub fn is_pending(self) -> bool {
        self == Self::Pending
    }
}

/// A value and the sync state of the write that made it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Synced<T> {
    pub value: T,
    pub sync: SyncState,
}

/// A config layer: the global layer of a server, or the layer of one workspace.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ConfigTarget {
    Global,
    Workspace(WorkspaceId),
}

impl ConfigTarget {
    /// The path of the layer, without `/files`.
    pub(crate) fn base(self) -> String {
        match self {
            Self::Global => "/config/global".to_owned(),
            Self::Workspace(ws) => format!("/workspaces/{ws}/config"),
        }
    }
}

/// Percent-encode a path. Each segment is encoded. The `/` between segments stays.
pub(crate) fn encode_path(path: &str) -> String {
    let mut out = String::with_capacity(path.len());
    for byte in path.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' | b'/' => {
                out.push(byte as char)
            }
            other => out.push_str(&format!("%{other:02X}")),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paths_keep_slashes_and_encode_the_rest() {
        assert_eq!(encode_path("skills/a b/SKILL.md"), "skills/a%20b/SKILL.md");
        assert_eq!(encode_path("x?y#z%"), "x%3Fy%23z%25");
        assert_eq!(encode_path("é"), "%C3%A9");
    }

    #[test]
    fn sync_header_values() {
        assert_eq!(SyncState::from_header(Some("ok")), SyncState::Ok);
        assert_eq!(SyncState::from_header(Some("pending")), SyncState::Pending);
        assert_eq!(SyncState::from_header(Some("x")), SyncState::Unknown);
        assert_eq!(SyncState::from_header(None), SyncState::Unknown);
    }
}
