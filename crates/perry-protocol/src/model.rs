//! Enums and entity types. They follow the data model in design section 5.
//!
//! Entity types are the public view. They leave out secret fields such as
//! token hashes and encrypted secret values.

use crate::Timestamp;
use crate::ids::*;
use serde::{Deserialize, Serialize};

/// Role of a member in a workspace.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Role {
    Owner,
    Editor,
    Viewer,
}

/// Status of a session.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SessionStatus {
    Idle,
    Running,
    WaitingUi,
    Error,
    Stopped,
}

/// What started a session.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SessionTrigger {
    Manual,
    Schedule,
    /// A child session that a `delegate` tool call made (design-v2 section 7).
    Delegate,
    /// A child session that a user made next to a session (design-v3 section 5).
    SideChat,
}

/// Where a new session runs (design section 11).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SessionMode {
    /// In the main checkout of the project.
    Checkout,
    /// In a new git worktree.
    Worktree,
}

/// How a prompt reaches the agent (design section 9.3).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PromptBehavior {
    Prompt,
    Steer,
    FollowUp,
}

/// Worktree rule of a schedule (design section 12).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WorktreeMode {
    FreshWorktree,
    FixedBranch,
    Checkout,
}

/// What a schedule does when the last run is still open.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OverlapPolicy {
    Skip,
    Queue,
    Parallel,
}

/// What a schedule does for runs missed during downtime.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CatchUpPolicy {
    Skip,
    RunOnce,
}

/// State of the runner container of a workspace.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RunnerState {
    Stopped,
    Starting,
    Running,
    Error,
}

/// Scope of a config file.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ConfigScope {
    Global,
    Workspace,
}

/// Scope of a secret.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum SecretScope {
    Global,
    Workspace,
    User,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct User {
    pub id: UserId,
    pub email: Option<String>,
    pub display_name: Option<String>,
    pub is_admin: bool,
    pub created_at: Timestamp,
    pub last_seen_at: Option<Timestamp>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Workspace {
    pub id: WorkspaceId,
    pub slug: String,
    pub name: String,
    pub owner_id: UserId,
    pub runner_state: RunnerState,
    pub runner_image: Option<String>,
    /// The image of this workspace. Missing: the workspace uses `[docker] workspace_image`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub image_override: Option<String>,
    /// The CPU limit of this workspace, for example `"3.5"`. Missing: it uses `[docker] cpus`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cpus_override: Option<String>,
    /// The memory limit of this workspace, for example `"12g"`. Missing: it uses `[docker] memory`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub memory_override: Option<String>,
    pub created_at: Timestamp,
    pub archived_at: Option<Timestamp>,
    /// The role of the calling user in this workspace. `None` for an instance admin who is not a member.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub my_role: Option<Role>,
    /// `true` when the runner container uses an older image than `docker.runner_image`. The
    /// server replaces an idle runner by itself; a busy one shows this flag. Missing: the
    /// server has not checked, or it cannot tell.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub runner_image_outdated: Option<bool>,
    /// Where `/ws` of the runner container is: a Docker volume or a folder of the host
    /// (`[docker] workspace_data_dir`). Missing: the server has not started the container since
    /// its own start, or it cannot tell.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub data_place: Option<DataPlace>,
    /// Continue the turns that a restart stopped (design v8 section 4). The default is on.
    #[serde(default = "default_true")]
    pub auto_continue: bool,
}

/// The place of the data (`/ws`) of a workspace container.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DataPlace {
    /// A Docker volume.
    Volume,
    /// A folder of the Docker host.
    Folder,
}

fn default_true() -> bool {
    true
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Member {
    pub workspace_id: WorkspaceId,
    pub user: User,
    pub role: Role,
    pub added_by: Option<UserId>,
    pub added_at: Timestamp,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Project {
    pub id: ProjectId,
    pub workspace_id: WorkspaceId,
    pub slug: String,
    pub name: String,
    pub git_url: Option<String>,
    pub default_branch: String,
    /// Path of the main checkout inside the runner.
    pub path: String,
    pub created_at: Timestamp,
    pub archived_at: Option<Timestamp>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Worktree {
    pub id: WorktreeId,
    pub project_id: ProjectId,
    pub path: String,
    pub branch: String,
    pub base_branch: String,
    pub created_at: Timestamp,
    pub removed_at: Option<Timestamp>,
}

/// Where the branch of a restored session worktree came from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RestoredFrom {
    /// The branch of the session still existed.
    Branch,
    /// The branch was made again at the commit that the session started from.
    BaseCommit,
    /// The branch was made again at the current tip of the base branch, because no start
    /// commit is known (the session is from before Perry stored it). The UI shows a note.
    BaseTip,
    /// The worktree was already there (a repeated restore).
    Existing,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Session {
    pub id: SessionId,
    pub workspace_id: WorkspaceId,
    /// `None` for a chat (a session without a project). A chat has no worktree.
    #[serde(default)]
    pub project_id: Option<ProjectId>,
    pub pi_session_id: Option<String>,
    pub title: Option<String>,
    pub cwd: String,
    pub worktree: Option<Worktree>,
    pub model: Option<String>,
    pub status: SessionStatus,
    pub trigger: SessionTrigger,
    pub schedule_run_id: Option<ScheduleRunId>,
    /// The parent of a delegate or side chat session. `None` for all other sessions.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent_session_id: Option<SessionId>,
    pub created_by: Option<UserId>,
    /// A private session is visible only to its owner (`created_by`). Design v10 section 2.
    /// An old server does not send the field: `false` when missing.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub private: bool,
    pub created_at: Timestamp,
    pub last_activity_at: Option<Timestamp>,
    pub archived_at: Option<Timestamp>,
    pub cost_usd: f64,
    pub tokens_in: u64,
    pub tokens_out: u64,
    /// Counter of meaningful activity. See design v2 section 4.4. Only the server changes it.
    #[serde(default)]
    pub activity_rev: u64,
    /// Counter that the server raises at each change of the session row. A client keeps the
    /// value with the highest `rev`. 0 when missing.
    #[serde(default)]
    pub rev: u64,
    /// The time of the last recorded prompt.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_prompt_at: Option<Timestamp>,
    /// The time of the last run end (`agent_end`) or change to `error`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_run_ended_at: Option<Timestamp>,
    /// The number of children (delegates and side chats) that are not archived. 0 when missing.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub child_count: u64,
    /// For a side chat: the id of the last pi entry that came from the parent when the side
    /// chat forked. `None` for other sessions, and for a side chat of an empty parent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fork_entry_id: Option<String>,
    /// For a session that was forked from a message of another session (WI-064): the id of
    /// that session. The new session is top-level, so this is not `parent_session_id`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub forked_from: Option<SessionId>,
    /// The threads that prompts of this session linked (WI-072, design-v5 section 7.1). Empty
    /// when none. The server fills it for the views that it sends.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub links: Vec<SessionLink>,
    /// A restart stopped the last turn (design v8 section 4). The session is `stopped`. `None`
    /// for all other sessions.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub interruption: Option<SessionInterruption>,
}

/// A turn that a restart stopped, and what happens to it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionInterruption {
    /// When the server found the loss.
    pub at: Timestamp,
    /// Why the turn stopped.
    pub reason: InterruptReason,
    /// A question to the user had no answer.
    #[serde(default)]
    pub waiting_ui: bool,
    /// What happens next.
    pub continue_state: ContinueState,
}

/// Why a turn stopped.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum InterruptReason {
    /// The workspace container restarted (a new runner epoch, or the runner was down).
    Restart,
    /// The runner did not know the session any more.
    UnknownSession,
    /// The agent process exited while it worked.
    ProcessExit,
}

/// The state of the continue of an interrupted turn.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ContinueState {
    /// The server will send the continue prompt when the runner is ready.
    Pending,
    /// The server did not continue the turn (the setting is off, or the turn stopped again in
    /// the first 60 seconds). The user can press "Continue".
    Manual,
    /// The server sent the continue prompt.
    Sent,
}

/// A link from a session to another thread of the same workspace (WI-072).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionLink {
    pub id: SessionId,
    /// The title of the target now.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    pub kind: SessionTrigger,
    /// The target is archived. It stays readable.
    #[serde(default)]
    pub archived: bool,
    // ---- WI-147 / WI-148 (design v9 section 10.2): a target in another workspace ----
    /// The workspace of the target. Set only for a target in another workspace.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace_id: Option<WorkspaceId>,
    /// The name of that workspace. Set together with `workspace_id`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workspace_name: Option<String>,
}

/// The settle and seen state of one session for one user.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionMarks {
    pub session_id: SessionId,
    /// The `activity_rev` at the time of the settle. `None` when the session is not settled.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub settled_rev: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub settled_at: Option<Timestamp>,
    /// The time of the last explicit unsettle.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub unsettled_at: Option<Timestamp>,
    /// The `activity_rev` that the user has seen. `None` when the user has seen nothing.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub seen_rev: Option<u64>,
    /// Counter that the server raises at each change of these marks. A client ignores a value
    /// with a lower `version` than the one that it has. 0 when missing.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub version: u64,
}

fn is_zero(v: &u64) -> bool {
    *v == 0
}

/// One tab of the right panel of a session. All users of the session share the tab list
/// (design v6 section 11.3).
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(tag = "kind", content = "id", rename_all = "snake_case")]
pub enum PanelTab {
    /// The file browser.
    Files,
    /// One open file, by path relative to the session `cwd`.
    File(String),
    /// The transcript of a delegate session.
    Delegate(SessionId),
    /// A side chat.
    Chat(SessionId),
    /// A terminal of the session.
    Terminal(TerminalId),
}

/// The shared tab list of one session and its revision.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PanelTabs {
    /// The tabs in the order of the tab bar. No tab is twice in the list.
    pub tabs: Vec<PanelTab>,
    /// Counter that the server raises at each change of the list. 0 means "never stored".
    pub rev: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Schedule {
    pub id: ScheduleId,
    pub workspace_id: WorkspaceId,
    pub project_id: Option<ProjectId>,
    pub name: String,
    pub cron: String,
    /// IANA time zone name, for example `Europe/Berlin`.
    pub timezone: String,
    pub prompt: String,
    pub model: Option<String>,
    pub worktree_mode: WorktreeMode,
    pub branch: Option<String>,
    pub overlap: OverlapPolicy,
    pub catch_up: CatchUpPolicy,
    pub enabled: bool,
    pub next_run_at: Option<Timestamp>,
    pub created_by: Option<UserId>,
    pub created_at: Timestamp,
    /// Counts the edits of the schedule. Send it as `If-Match` in a `PATCH`. A missing value
    /// (an older server) is 0.
    #[serde(default)]
    pub revision: u64,
    /// A private schedule makes private sessions of its owner (design v10 section 2.2).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub private: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ScheduleRun {
    pub id: ScheduleRunId,
    pub schedule_id: ScheduleId,
    pub session_id: Option<SessionId>,
    pub planned_at: Timestamp,
    pub started_at: Option<Timestamp>,
    pub finished_at: Option<Timestamp>,
    /// Free text outcome, for example `started`, `skipped` or `failed`.
    pub outcome: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ConfigFile {
    pub scope: ConfigScope,
    pub workspace_id: Option<WorkspaceId>,
    pub path: String,
    pub content: String,
    pub updated_by: Option<UserId>,
    pub updated_at: Timestamp,
    /// Counts the writes of the file. Send it as `If-Match` in a `PUT`. A missing value (an
    /// older server) is 0.
    #[serde(default)]
    pub revision: u64,
}

/// Public view of a secret. It never has the value.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SecretInfo {
    pub scope: SecretScope,
    pub name: String,
    pub updated_at: Timestamp,
}

/// Public view of an SSH key (WI-164, design-v11 section 3). It never has the private key.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SshKeyInfo {
    /// The level of the key: `global` (the instance), `workspace` or `user`.
    pub scope: SecretScope,
    pub name: String,
    /// The type of the key, as in the public key line (for example `ssh-ed25519`).
    pub key_type: String,
    /// The public key as one line, for example for the page of a git host.
    pub public_key: String,
    /// The fingerprint, as `ssh-keygen -l` shows it (`SHA256:...`).
    pub fingerprint: String,
    /// `true` when the private key needs a passphrase. The passphrase is not stored.
    pub has_passphrase: bool,
    pub created_at: Timestamp,
    pub updated_at: Timestamp,
}

/// Why a terminal ended.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TerminalExitReason {
    /// The shell exited. `code` has the exit status (`null` after a signal).
    Exited,
    /// A user closed the terminal (`DELETE /terminals/{t}`).
    Closed,
    /// The session of the terminal was archived or deleted.
    SessionArchived,
    /// The terminal had no watcher for 24 hours.
    Timeout,
    /// The runner process restarted. Terminals do not live through a restart.
    RunnerRestarted,
    /// The executor of the terminal lost its connection to the server, or it was revoked
    /// (design-v6). The terminal is gone.
    ExecutorLost,
}

/// A shell on a PTY in the runner (design-v2 section 8.3).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Terminal {
    pub id: TerminalId,
    pub session_id: SessionId,
    pub title: String,
    pub created_by: Option<UserId>,
    pub created_at: Timestamp,
    pub exited: bool,
    /// The executor that holds the terminal. `None` for a terminal on the home runner.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub executor_id: Option<ExecutorId>,
    /// The name of that executor at the time of the open. The UI uses it for the tab title.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub executor_name: Option<String>,
}

/// One model that pi offers (design-v3 section 3).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModelInfo {
    pub provider: String,
    pub id: String,
    pub name: String,
    /// `true` when the model can think.
    #[serde(default)]
    pub reasoning: bool,
    /// The thinking levels of the model. A model without reasoning has `["off"]`.
    pub thinking_levels: Vec<String>,
    /// The input types of the model: `"text"` and `"image"` (from pi). An empty list means
    /// that the runner did not say (an older runner): the UI treats it as text and image.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub input: Vec<String>,
}

impl ModelInfo {
    /// Can the model read images? Unknown (`input` empty) counts as yes.
    pub fn accepts_images(&self) -> bool {
        self.input.is_empty() || self.input.iter().any(|i| i == "image")
    }
}

/// The prompts that pi holds in its queue: steering messages and follow-up messages.
///
/// Pi sends the complete queue in each `queue_update` event. The runner keeps the last one
/// and gives it with the entries (`EntriesResponse.queue`).
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct QueuedPrompts {
    #[serde(default)]
    pub steering: Vec<String>,
    #[serde(default)]
    pub follow_up: Vec<String>,
}

impl QueuedPrompts {
    /// Read a pi `queue_update` event (`{steering, followUp}`). A missing or wrong field
    /// gives an empty list.
    pub fn from_event(event: &serde_json::Value) -> Self {
        let list = |key: &str| {
            event
                .get(key)
                .and_then(serde_json::Value::as_array)
                .map(|items| {
                    items
                        .iter()
                        .filter_map(|i| i.as_str().map(str::to_owned))
                        .collect()
                })
                .unwrap_or_default()
        };
        Self {
            steering: list("steering"),
            follow_up: list("followUp"),
        }
    }

    pub fn is_empty(&self) -> bool {
        self.steering.is_empty() && self.follow_up.is_empty()
    }
}

#[cfg(test)]
mod session_link_tests {
    use super::*;

    #[test]
    fn a_link_in_another_workspace_has_the_two_optional_fields() {
        let old = serde_json::json!({
            "id": "0190a000-0000-7000-8000-000000000020",
            "title": "Plan", "kind": "manual", "archived": false
        });
        // An old payload has no workspace fields and does not write them back.
        let link: SessionLink = serde_json::from_value(old.clone()).unwrap();
        assert_eq!(
            (link.workspace_id, link.workspace_name.clone()),
            (None, None)
        );
        assert_eq!(serde_json::to_value(&link).unwrap(), old);
        // A link of another workspace has both fields.
        let mut new = old;
        new["workspace_id"] = "0190a000-0000-7000-8000-000000000007".into();
        new["workspace_name"] = "Fabrum".into();
        let link: SessionLink = serde_json::from_value(new.clone()).unwrap();
        assert_eq!(link.workspace_name.as_deref(), Some("Fabrum"));
        assert_eq!(serde_json::to_value(&link).unwrap(), new);
    }
}
