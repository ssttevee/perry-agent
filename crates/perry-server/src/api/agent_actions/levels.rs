//! The level table of the agent actions (design-v10 section 4.1).
//!
//! One table, one row for each action. The server looks up the row of each call, so a call
//! that has no row is refused and no code path can skip the level.
//!
//! The key of a row is `tool` and `action`. For `perry_session` and `perry_schedule`, `action`
//! is the action of the tool. For `perry_config`, the extension joins the three fields of the
//! tool with dots: `<scope>.<area>.<action>`, for example `workspace.env.set` or
//! `instance.files.write`.
//!
//! The rows of the three tools are in separate blocks (`SESSION`, `CONFIG`, `SCHEDULE`). A
//! work item that changes a level edits its own block only. The level is a decision of the
//! user (design-v10 section 4.1), so a change needs a new decision.

use crate::db::Action;

/// What the server does before it runs an action.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Level {
    /// The server does the action at once.
    Free,
    /// The user of the call must confirm in the app first (design-v10 section 5).
    Confirm,
    /// The server refuses the action.
    No,
}

impl Level {
    /// The name in the record (`agent_actions.level`).
    pub fn as_str(self) -> &'static str {
        match self {
            Level::Free => "free",
            Level::Confirm => "confirm",
            Level::No => "no",
        }
    }
}

/// One row of the table.
#[derive(Debug, Clone, Copy)]
pub struct Row {
    pub tool: &'static str,
    pub action: &'static str,
    /// The level in a shared session.
    pub shared: Level,
    /// The level in a private session.
    pub private: Level,
    /// The right that the user of the call must have in the workspace (or in the instance
    /// for `EditGlobalConfig`). The agent never gets more than this user.
    pub right: Action,
    /// The action changes something. A change adds a row to the record. A read does not.
    pub writes: bool,
}

impl Row {
    /// The level for a session.
    pub fn level(&self, private: bool) -> Level {
        if private { self.private } else { self.shared }
    }
}

use Action::{
    EditGlobalConfig as INSTANCE, ManageDotfiles, ManageEnv, ManageMembers, ManageProjects,
    ManageSchedules, ManageSecrets, ManageWorkspaceConfig as CONFIG_RIGHT, UseSessions, View,
};
use Level::{Confirm, Free, No};

/// A read: no record, the level is `free`.
const fn read(tool: &'static str, action: &'static str, right: Action) -> Row {
    Row {
        tool,
        action,
        shared: Free,
        private: Free,
        right,
        writes: false,
    }
}

/// A change without a question.
const fn free(tool: &'static str, action: &'static str, right: Action) -> Row {
    Row {
        tool,
        action,
        shared: Free,
        private: Free,
        right,
        writes: true,
    }
}

/// A change that needs a confirmation in a shared session.
const fn gated(tool: &'static str, action: &'static str, right: Action) -> Row {
    Row {
        tool,
        action,
        shared: Confirm,
        private: Free,
        right,
        writes: true,
    }
}

/// A read of the instance level: an admin in a private session only.
const fn instance_read(action: &'static str) -> Row {
    Row {
        tool: CONFIG_TOOL,
        action,
        shared: No,
        private: Free,
        right: INSTANCE,
        writes: false,
    }
}

/// A change of the instance level: an admin in a private session, with a confirmation.
const fn instance_write(action: &'static str) -> Row {
    Row {
        tool: CONFIG_TOOL,
        action,
        shared: No,
        private: Confirm,
        right: INSTANCE,
        writes: true,
    }
}

/// A read of the keys of the user: a private session only.
const fn user_read(action: &'static str) -> Row {
    Row {
        tool: CONFIG_TOOL,
        action,
        shared: No,
        private: Free,
        right: View,
        writes: false,
    }
}

/// A change of the keys of the user: a private session only. It is free there, as a change of
/// the workspace level is (the user is the owner of the session).
const fn user_write(action: &'static str) -> Row {
    Row {
        tool: CONFIG_TOOL,
        action,
        shared: No,
        private: Free,
        right: View,
        writes: true,
    }
}

pub const SESSION_TOOL: &str = "perry_session";
pub const CONFIG_TOOL: &str = "perry_config";
pub const SCHEDULE_TOOL: &str = "perry_schedule";

/// `perry_session` (WI-159).
pub const SESSION: &[Row] = &[
    read(SESSION_TOOL, "list", View),
    read(SESSION_TOOL, "get", View),
    free(SESSION_TOOL, "create", UseSessions),
    // Title, model, thinking level and archive.
    free(SESSION_TOOL, "update", UseSessions),
    free(SESSION_TOOL, "compact", UseSessions),
    free(SESSION_TOOL, "fork", UseSessions),
    free(SESSION_TOOL, "side_chat", UseSessions),
    free(SESSION_TOOL, "abort", UseSessions),
    gated(SESSION_TOOL, "delete", UseSessions),
];

/// `perry_config` (WI-160). Key: `<scope>.<area>.<action>`.
pub const CONFIG: &[Row] = &[
    // Workspace config files: `AGENTS.md`, prompts, skills, extensions, `models.json`. A read
    // has the right of the REST route (`View`). WI-160 corrected the rights of the reads after it
    // checked them against the routes (design-v10 section 7.4).
    read(CONFIG_TOOL, "workspace.files.list", View),
    read(CONFIG_TOOL, "workspace.files.read", View),
    gated(CONFIG_TOOL, "workspace.files.write", CONFIG_RIGHT),
    gated(CONFIG_TOOL, "workspace.files.delete", CONFIG_RIGHT),
    // Pi settings.
    read(CONFIG_TOOL, "workspace.pi_settings.schema", View),
    read(CONFIG_TOOL, "workspace.pi_settings.get", CONFIG_RIGHT),
    gated(CONFIG_TOOL, "workspace.pi_settings.set", CONFIG_RIGHT),
    // Providers: `models.json`, the key secret and the discovery of models.
    read(CONFIG_TOOL, "workspace.providers.list", View),
    gated(CONFIG_TOOL, "workspace.providers.set", CONFIG_RIGHT),
    gated(CONFIG_TOOL, "workspace.providers.delete", CONFIG_RIGHT),
    gated(CONFIG_TOOL, "workspace.providers.discover", CONFIG_RIGHT),
    // Discovery providers: `perry-providers.json` and the key secret (WI-162). `refresh` changes
    // no setting, but it reaches a host from the container, so it asks and has a record.
    read(CONFIG_TOOL, "workspace.discovery_providers.list", View),
    gated(
        CONFIG_TOOL,
        "workspace.discovery_providers.set",
        CONFIG_RIGHT,
    ),
    gated(
        CONFIG_TOOL,
        "workspace.discovery_providers.delete",
        CONFIG_RIGHT,
    ),
    gated(
        CONFIG_TOOL,
        "workspace.discovery_providers.refresh",
        CONFIG_RIGHT,
    ),
    // Environment.
    read(CONFIG_TOOL, "workspace.env.get", View),
    gated(CONFIG_TOOL, "workspace.env.set", ManageEnv),
    gated(CONFIG_TOOL, "workspace.env.unset", ManageEnv),
    // Secrets: names only. A value is never read.
    read(CONFIG_TOOL, "workspace.secrets.list", ManageSecrets),
    gated(CONFIG_TOOL, "workspace.secrets.set", ManageSecrets),
    gated(CONFIG_TOOL, "workspace.secrets.delete", ManageSecrets),
    // Projects.
    read(CONFIG_TOOL, "workspace.projects.list", View),
    read(CONFIG_TOOL, "workspace.projects.branches", View),
    free(CONFIG_TOOL, "workspace.projects.add", ManageProjects),
    free(CONFIG_TOOL, "workspace.projects.update", ManageProjects),
    free(CONFIG_TOOL, "workspace.projects.archive", ManageProjects),
    gated(CONFIG_TOOL, "workspace.projects.delete", ManageProjects),
    // Workspace links. A new link needs the owner of both workspaces or an admin (the route
    // checks the other workspace). A remove needs the owner of one of the two: the route checks
    // it, so the row has `View`.
    read(CONFIG_TOOL, "workspace.links.list", View),
    gated(CONFIG_TOOL, "workspace.links.create", ManageMembers),
    gated(CONFIG_TOOL, "workspace.links.remove", View),
    // The instance level: config files, pi settings and providers (the global layer), the
    // environment and the secrets. Admins in a private session only.
    instance_read("instance.files.list"),
    instance_read("instance.files.read"),
    instance_write("instance.files.write"),
    instance_write("instance.files.delete"),
    instance_read("instance.pi_settings.schema"),
    instance_read("instance.pi_settings.get"),
    instance_write("instance.pi_settings.set"),
    instance_read("instance.providers.list"),
    instance_write("instance.providers.set"),
    instance_write("instance.providers.delete"),
    instance_write("instance.providers.discover"),
    instance_read("instance.discovery_providers.list"),
    instance_write("instance.discovery_providers.set"),
    instance_write("instance.discovery_providers.delete"),
    instance_write("instance.discovery_providers.refresh"),
    instance_read("instance.env.get"),
    instance_write("instance.env.set"),
    instance_write("instance.env.unset"),
    instance_read("instance.secrets.list"),
    instance_write("instance.secrets.set"),
    instance_write("instance.secrets.delete"),
    // SSH keys (WI-168, design-v11 section 5). The levels of the `secrets` rows. There is no
    // import: a private key never goes through a tool call. A key has no passphrase.
    read(CONFIG_TOOL, "workspace.ssh_keys.list", ManageSecrets),
    gated(CONFIG_TOOL, "workspace.ssh_keys.generate", ManageSecrets),
    gated(CONFIG_TOOL, "workspace.ssh_keys.delete", ManageSecrets),
    instance_read("instance.ssh_keys.list"),
    instance_write("instance.ssh_keys.generate"),
    instance_write("instance.ssh_keys.delete"),
    // The keys of the user: a private session of that user only. The core refuses the shared
    // level, and the tool checks the private flag again.
    user_read("user.ssh_keys.list"),
    user_write("user.ssh_keys.generate"),
    user_write("user.ssh_keys.delete"),
    // Dotfiles (WI-168). A read needs `ManageDotfiles`, as the REST route does.
    read(CONFIG_TOOL, "workspace.dotfiles.list", ManageDotfiles),
    read(CONFIG_TOOL, "workspace.dotfiles.read", ManageDotfiles),
    gated(CONFIG_TOOL, "workspace.dotfiles.write", ManageDotfiles),
    gated(CONFIG_TOOL, "workspace.dotfiles.delete", ManageDotfiles),
    instance_read("instance.dotfiles.list"),
    instance_read("instance.dotfiles.read"),
    instance_write("instance.dotfiles.write"),
    instance_write("instance.dotfiles.delete"),
];

/// `perry_schedule` (WI-161).
pub const SCHEDULE: &[Row] = &[
    read(SCHEDULE_TOOL, "list", View),
    read(SCHEDULE_TOOL, "get", View),
    read(SCHEDULE_TOOL, "runs", View),
    free(SCHEDULE_TOOL, "create", ManageSchedules),
    free(SCHEDULE_TOOL, "update", ManageSchedules),
    free(SCHEDULE_TOOL, "delete", ManageSchedules),
    free(SCHEDULE_TOOL, "run", ManageSchedules),
];

/// Rows for the tests of the core. The tool `perry_test` exists only in a test build.
#[cfg(test)]
pub const TEST: &[Row] = &[
    read("perry_test", "read", View),
    free("perry_test", "free", UseSessions),
    gated("perry_test", "gated", UseSessions),
    Row {
        tool: "perry_test",
        action: "always_confirm",
        shared: Confirm,
        private: Confirm,
        right: UseSessions,
        writes: true,
    },
    Row {
        tool: "perry_test",
        action: "never",
        shared: No,
        private: No,
        right: UseSessions,
        writes: true,
    },
    // A right that an editor does not have.
    free("perry_test", "secret_right", ManageSecrets),
    instance_test("admin_only"),
];

#[cfg(test)]
const fn instance_test(action: &'static str) -> Row {
    Row {
        tool: "perry_test",
        action,
        shared: No,
        private: Confirm,
        right: INSTANCE,
        writes: true,
    }
}

/// All rows. The order has no meaning.
pub fn all() -> impl Iterator<Item = &'static Row> {
    let rows = SESSION.iter().chain(CONFIG).chain(SCHEDULE);
    #[cfg(test)]
    let rows = rows.chain(TEST);
    rows
}

/// The row of an action. `None` for an unknown tool or action: the server refuses it.
pub fn find(tool: &str, action: &str) -> Option<&'static Row> {
    all().find(|r| r.tool == tool && r.action == action)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    /// The table of design-v10 section 4.1, written again as the user decided it. Each entry
    /// is `(tool, action, shared, private)`. The test compares it with the code.
    fn decided() -> Vec<(&'static str, &'static str, Level, Level)> {
        let mut rows = Vec::new();
        // Own session and other sessions: free. Delete: confirm in a shared session.
        for a in [
            "list",
            "get",
            "create",
            "update",
            "compact",
            "fork",
            "side_chat",
            "abort",
        ] {
            rows.push((SESSION_TOOL, a, Free, Free));
        }
        rows.push((SESSION_TOOL, "delete", Confirm, Free));
        // Schedules: free.
        for a in ["list", "get", "runs", "create", "update", "delete", "run"] {
            rows.push((SCHEDULE_TOOL, a, Free, Free));
        }
        // Workspace config: confirm in a shared session, free in a private one. Reads are
        // free. Projects (not delete) and the list of links are free.
        for (key, shared) in [
            ("workspace.files.list", Free),
            ("workspace.files.read", Free),
            ("workspace.files.write", Confirm),
            ("workspace.files.delete", Confirm),
            ("workspace.pi_settings.schema", Free),
            ("workspace.pi_settings.get", Free),
            ("workspace.pi_settings.set", Confirm),
            ("workspace.providers.list", Free),
            ("workspace.providers.set", Confirm),
            ("workspace.providers.delete", Confirm),
            ("workspace.providers.discover", Confirm),
            ("workspace.discovery_providers.list", Free),
            ("workspace.discovery_providers.set", Confirm),
            ("workspace.discovery_providers.delete", Confirm),
            ("workspace.discovery_providers.refresh", Confirm),
            ("workspace.env.get", Free),
            ("workspace.env.set", Confirm),
            ("workspace.env.unset", Confirm),
            ("workspace.secrets.list", Free),
            ("workspace.secrets.set", Confirm),
            ("workspace.secrets.delete", Confirm),
            ("workspace.projects.list", Free),
            ("workspace.projects.branches", Free),
            ("workspace.projects.add", Free),
            ("workspace.projects.update", Free),
            ("workspace.projects.archive", Free),
            ("workspace.projects.delete", Confirm),
            ("workspace.links.list", Free),
            ("workspace.links.create", Confirm),
            ("workspace.links.remove", Confirm),
            ("workspace.ssh_keys.list", Free),
            ("workspace.ssh_keys.generate", Confirm),
            ("workspace.ssh_keys.delete", Confirm),
            ("workspace.dotfiles.list", Free),
            ("workspace.dotfiles.read", Free),
            ("workspace.dotfiles.write", Confirm),
            ("workspace.dotfiles.delete", Confirm),
        ] {
            rows.push((CONFIG_TOOL, key, shared, Free));
        }
        // The instance level: no in a shared session. In a private session of an admin, each
        // change needs a confirmation and a read is free.
        for key in [
            "instance.files.list",
            "instance.files.read",
            "instance.pi_settings.schema",
            "instance.pi_settings.get",
            "instance.providers.list",
            "instance.discovery_providers.list",
            "instance.env.get",
            "instance.secrets.list",
            "instance.ssh_keys.list",
            "instance.dotfiles.list",
            "instance.dotfiles.read",
        ] {
            rows.push((CONFIG_TOOL, key, No, Free));
        }
        // The keys of the user: a private session of that user only, and free there.
        for key in [
            "user.ssh_keys.list",
            "user.ssh_keys.generate",
            "user.ssh_keys.delete",
        ] {
            rows.push((CONFIG_TOOL, key, No, Free));
        }
        for key in [
            "instance.files.write",
            "instance.files.delete",
            "instance.pi_settings.set",
            "instance.providers.set",
            "instance.providers.delete",
            "instance.providers.discover",
            "instance.discovery_providers.set",
            "instance.discovery_providers.delete",
            "instance.discovery_providers.refresh",
            "instance.env.set",
            "instance.env.unset",
            "instance.secrets.set",
            "instance.secrets.delete",
            "instance.ssh_keys.generate",
            "instance.ssh_keys.delete",
            "instance.dotfiles.write",
            "instance.dotfiles.delete",
        ] {
            rows.push((CONFIG_TOOL, key, No, Confirm));
        }
        rows
    }

    fn production() -> impl Iterator<Item = &'static Row> {
        SESSION.iter().chain(CONFIG).chain(SCHEDULE)
    }

    #[test]
    fn each_row_has_the_level_that_the_user_decided() {
        let decided = decided();
        for (tool, action, shared, private) in &decided {
            let row = find(tool, action).unwrap_or_else(|| panic!("no row for {tool} {action}"));
            assert_eq!(row.shared, *shared, "shared level of {tool} {action}");
            assert_eq!(row.private, *private, "private level of {tool} {action}");
        }
        // No row without a decision, and no decision without a row.
        assert_eq!(production().count(), decided.len());
    }

    #[test]
    fn keys_are_unique() {
        let mut seen = HashSet::new();
        for row in all() {
            assert!(
                seen.insert((row.tool, row.action)),
                "{} {} twice",
                row.tool,
                row.action
            );
        }
    }

    #[test]
    fn the_rows_follow_the_rules_of_the_design() {
        for row in production() {
            let key = (row.tool, row.action);
            // A private session is never stricter than a shared one: it has the rights of
            // its owner (design-v10 section 1).
            assert!(row.private <= row.shared, "{key:?}");
            // A read is never a question, and it has no record.
            if !row.writes {
                assert_ne!(row.shared, Confirm, "{key:?}");
                assert_ne!(row.private, Confirm, "{key:?}");
            }
            // The instance level: admins only, never in a shared session.
            if row.action.starts_with("instance.") {
                assert_eq!(row.right, Action::EditGlobalConfig, "{key:?}");
                assert_eq!(row.shared, No, "{key:?}");
                assert_eq!(row.tool, CONFIG_TOOL, "{key:?}");
            } else if row.action.starts_with("user.") {
                // The keys of the user (WI-168): `ssh_keys` only, a private session only.
                assert_eq!(row.tool, CONFIG_TOOL, "{key:?}");
                assert!(row.action.starts_with("user.ssh_keys."), "{key:?}");
                assert_eq!(row.shared, No, "{key:?}");
                assert_ne!(row.right, Action::EditGlobalConfig, "{key:?}");
            } else {
                assert_ne!(row.right, Action::EditGlobalConfig, "{key:?}");
                assert_ne!(row.shared, No, "{key:?}");
            }
            // A `perry_config` key has a scope, an area and an action.
            if row.tool == CONFIG_TOOL {
                assert_eq!(row.action.split('.').count(), 3, "{key:?}");
            }
        }
    }

    #[test]
    fn what_an_agent_never_does_has_no_row() {
        // Design-v10 section 4.1: members and roles, executors, the image and the CPU of a
        // workspace, recreate, imports, terminals, panel tabs, attachments, marks, the app.
        for area in [
            "members",
            "roles",
            "executors",
            "image",
            "cpu",
            "recreate",
            "imports",
            "terminals",
            "panel_tabs",
            "attachments",
            "marks",
            "app",
        ] {
            for scope in ["workspace", "instance"] {
                for action in ["list", "get", "set", "create", "delete", "remove", "write"] {
                    let key = format!("{scope}.{area}.{action}");
                    assert!(find(CONFIG_TOOL, &key).is_none(), "{key}");
                }
            }
        }
        // The instance level has no projects and no links.
        assert!(find(CONFIG_TOOL, "instance.projects.list").is_none());
        assert!(find(CONFIG_TOOL, "instance.links.create").is_none());
        // A secret value cannot be read.
        assert!(find(CONFIG_TOOL, "workspace.secrets.get").is_none());
        assert!(find(CONFIG_TOOL, "workspace.secrets.read").is_none());
        // An unknown tool.
        assert!(find("perry_members", "list").is_none());
        assert!(find(SESSION_TOOL, "nope").is_none());
    }
}
