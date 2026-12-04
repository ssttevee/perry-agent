//! ID newtypes. Each ID is a UUID v7. On the wire it is a hyphenated lowercase string.

use serde::{Deserialize, Serialize};
use std::fmt;
use std::str::FromStr;
use uuid::Uuid;

/// Error for an ID or a topic that is not valid.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum IdError {
    #[error("invalid UUID: {0}")]
    Parse(String),
    #[error("UUID is not a valid version 7 UUID: {0}")]
    NotV7(Uuid),
    #[error("invalid topic: {0}")]
    Topic(String),
}

macro_rules! id_type {
    ($(#[$doc:meta])* $name:ident) => {
        $(#[$doc])*
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
        #[serde(try_from = "Uuid", into = "Uuid")]
        pub struct $name(Uuid);

        impl $name {
            /// Make an ID from a UUID. Fails if the UUID is not version 7.
            pub fn from_uuid(uuid: Uuid) -> Result<Self, IdError> {
                if uuid.get_version_num() == 7 && uuid.get_variant() == uuid::Variant::RFC4122 {
                    Ok(Self(uuid))
                } else {
                    Err(IdError::NotV7(uuid))
                }
            }

            /// Make a new random ID. Needs the `generate` feature.
            #[cfg(feature = "generate")]
            pub fn new() -> Self {
                Self(Uuid::now_v7())
            }

            /// The inner UUID.
            pub fn as_uuid(&self) -> Uuid {
                self.0
            }
        }

        #[cfg(feature = "generate")]
        impl Default for $name {
            fn default() -> Self {
                Self::new()
            }
        }

        impl TryFrom<Uuid> for $name {
            type Error = IdError;
            fn try_from(uuid: Uuid) -> Result<Self, IdError> {
                Self::from_uuid(uuid)
            }
        }

        impl From<$name> for Uuid {
            fn from(id: $name) -> Uuid {
                id.0
            }
        }

        impl FromStr for $name {
            type Err = IdError;
            fn from_str(s: &str) -> Result<Self, IdError> {
                let uuid = Uuid::parse_str(s).map_err(|e| IdError::Parse(e.to_string()))?;
                Self::from_uuid(uuid)
            }
        }

        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                write!(f, "{}", self.0.hyphenated())
            }
        }
    };
}

id_type!(
    /// ID of a user.
    UserId
);
id_type!(
    /// ID of a workspace.
    WorkspaceId
);
id_type!(
    /// ID of a project.
    ProjectId
);
id_type!(
    /// ID of a Perry session. This is not the pi session ID.
    SessionId
);
id_type!(
    /// ID of a worktree.
    WorktreeId
);
id_type!(
    /// ID of a schedule.
    ScheduleId
);
id_type!(
    /// ID of one run of a schedule.
    ScheduleRunId
);
id_type!(
    /// ID of an API token.
    ApiTokenId
);
id_type!(
    /// ID of an executor (a machine that runs commands for sessions, design-v6).
    ExecutorId
);
id_type!(
    /// ID of a link between two workspaces (design-v9).
    WorkspaceLinkId
);
id_type!(
    /// ID of a terminal (a shell on a PTY in a runner).
    TerminalId
);

/// Correlation ID of a runner protocol request. The response echoes it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(transparent)]
pub struct RequestId(pub u64);

impl fmt::Display for RequestId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}", self.0)
    }
}

/// A WebSocket topic. On the wire it is a string: `workspace:<id>`, `session:<id>` or
/// `terminal:<id>`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(try_from = "String", into = "String")]
pub enum Topic {
    Workspace(WorkspaceId),
    Session(SessionId),
    Terminal(TerminalId),
}

impl fmt::Display for Topic {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Topic::Workspace(id) => write!(f, "workspace:{id}"),
            Topic::Session(id) => write!(f, "session:{id}"),
            Topic::Terminal(id) => write!(f, "terminal:{id}"),
        }
    }
}

impl FromStr for Topic {
    type Err = IdError;
    fn from_str(s: &str) -> Result<Self, IdError> {
        match s.split_once(':') {
            Some(("workspace", id)) => Ok(Topic::Workspace(id.parse()?)),
            Some(("session", id)) => Ok(Topic::Session(id.parse()?)),
            Some(("terminal", id)) => Ok(Topic::Terminal(id.parse()?)),
            _ => Err(IdError::Topic(s.to_owned())),
        }
    }
}

impl TryFrom<String> for Topic {
    type Error = IdError;
    fn try_from(s: String) -> Result<Self, IdError> {
        s.parse()
    }
}

impl From<Topic> for String {
    fn from(t: Topic) -> String {
        t.to_string()
    }
}
