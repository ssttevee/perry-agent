//! Typed values for the checked text columns.

use sqlx::encode::IsNull;
use sqlx::error::BoxDynError;
use sqlx::sqlite::{SqliteArgumentValue, SqliteTypeInfo, SqliteValueRef};
use sqlx::{Decode, Encode, Sqlite, Type};

/// The text of a column does not match a known value.
#[derive(Debug, thiserror::Error)]
#[error("unknown value `{value}` for {kind}")]
pub struct ParseEnumError {
    kind: &'static str,
    value: String,
}

macro_rules! text_enum {
    ($(#[$meta:meta])* $name:ident { $($(#[$vmeta:meta])* $variant:ident => $text:literal),+ $(,)? }) => {
        $(#[$meta])*
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
        pub enum $name {
            $($(#[$vmeta])* $variant),+
        }

        impl $name {
            /// The text stored in the database.
            pub fn as_str(self) -> &'static str {
                match self { $(Self::$variant => $text),+ }
            }
        }

        impl std::str::FromStr for $name {
            type Err = ParseEnumError;
            fn from_str(s: &str) -> Result<Self, Self::Err> {
                match s {
                    $($text => Ok(Self::$variant),)+
                    other => Err(ParseEnumError {
                        kind: stringify!($name),
                        value: other.to_string(),
                    }),
                }
            }
        }

        impl std::fmt::Display for $name {
            fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
                f.write_str(self.as_str())
            }
        }

        impl Type<Sqlite> for $name {
            fn type_info() -> SqliteTypeInfo {
                <str as Type<Sqlite>>::type_info()
            }
            fn compatible(ty: &SqliteTypeInfo) -> bool {
                <str as Type<Sqlite>>::compatible(ty)
            }
        }

        impl<'q> Encode<'q, Sqlite> for $name {
            fn encode_by_ref(
                &self,
                buf: &mut Vec<SqliteArgumentValue<'q>>,
            ) -> Result<IsNull, BoxDynError> {
                <&str as Encode<Sqlite>>::encode(self.as_str(), buf)
            }
        }

        impl<'r> Decode<'r, Sqlite> for $name {
            fn decode(value: SqliteValueRef<'r>) -> Result<Self, BoxDynError> {
                let text = <&str as Decode<Sqlite>>::decode(value)?;
                Ok(text.parse()?)
            }
        }
    };
}

text_enum! {
    /// Role of a user in a workspace.
    Role { Owner => "owner", Editor => "editor", Viewer => "viewer" }
}
text_enum! {
    /// Kind of an API token.
    TokenKind { WebSession => "web_session", Desktop => "desktop", Cli => "cli" }
}
text_enum! {
    /// Status of a session.
    SessionStatus {
        Idle => "idle", Running => "running", WaitingUi => "waiting_ui",
        Error => "error", Stopped => "stopped",
    }
}
text_enum! {
    /// What started a session.
    SessionTrigger {
        Manual => "manual", Schedule => "schedule", Delegate => "delegate",
        SideChat => "side_chat",
    }
}
text_enum! {
    /// Kind of a prompt that a user sent.
    PromptKind { Prompt => "prompt", Steer => "steer", FollowUp => "follow_up" }
}
text_enum! {
    /// How a schedule gets its working directory.
    WorktreeMode {
        FreshWorktree => "fresh_worktree", FixedBranch => "fixed_branch", Checkout => "checkout",
    }
}
text_enum! {
    /// What a schedule does when the last run is still open.
    Overlap { Skip => "skip", Queue => "queue", Parallel => "parallel" }
}
text_enum! {
    /// What a schedule does with the runs that it missed.
    CatchUp { Skip => "skip", RunOnce => "run_once" }
}
text_enum! {
    /// Scope of a config file.
    ConfigScope { Global => "global", Workspace => "workspace" }
}
text_enum! {
    /// Scope of a secret.
    SecretScope { Global => "global", Workspace => "workspace", User => "user" }
}
